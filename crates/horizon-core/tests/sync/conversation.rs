mod resume;

use std::fmt::Write as _;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant};

use horizon_conversation::composer::{
    BRACKETED_PASTE_END, BRACKETED_PASTE_START, PROMPT_SUBMIT_ENTER_DELAY, SUBMIT_ENTER_BYTES, plan_submit_bytes,
};
use horizon_conversation::{AgentKind, AssetRef, ConversationDocument, changed_blocks, document};
use horizon_core::sync::{
    ProfileName, RemoteConversationSnapshot, RemoteConversationStatus, SimulatedLinkRequest, SyncActivePrompt,
    SyncBoardAction, SyncBoardActionKind, SyncConversationFallbackReason, SyncDeviceRole, SyncHomeConfig,
    SyncHomeService, SyncInputOutcome, SyncNodeCatalog, SyncPanelKind, SyncPanelRef, SyncPanelRegistration,
    SyncPromptAction, SyncPromptDecision, SyncPublisher, SyncPublisherConfig, SyncSetAgentModelAction, SyncSubscriber,
    SyncSubscriberAuth, SyncSubscriberConfig, SyncWorkspaceSummary,
};
use horizon_core::{ConversationScrollTracker, Terminal, TerminalSpawnOptions, extract_grid_snapshot};
use horizon_hub::{HubConfig, HubHandle, start_hub, unix_now_ms};
use horizon_sync_protocol::{
    CAPABILITY_CONVERSATION_V1, ClientInputPayload, DEFAULT_INPUT_TTL_MS, EnvelopePayload, MAX_RAW_INPUT_BYTES,
    SyncEnvelope, conversation_delta_from_diff, conversation_full_chunks_from_document, encode_envelope,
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

fn spawn_shell_terminal(dir: &Path, script: String) -> Terminal {
    Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), script],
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
    .expect("spawn terminal")
}

pub(super) fn spawn_cat_terminal(dir: &Path) -> Terminal {
    let mut term = spawn_shell_terminal(dir, "stty -echo raw; printf '__READY__\\r\\n'; exec cat".into());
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

fn write_and_drain(term: &mut Terminal, bytes: &[u8]) {
    term.write_input(bytes);
    let deadline = Instant::now() + ms(1_000);
    let start_gen = term.content_generation();
    while Instant::now() < deadline {
        let _ = term.process_events();
        if term.content_generation() != start_gen {
            sleep(ms(15));
            let _ = term.process_events();
            break;
        }
        sleep(ms(5));
    }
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

pub(super) fn catalog_for(panels: Vec<(&str, SyncPanelKind, &Terminal)>) -> SyncNodeCatalog {
    let mut ws = SyncWorkspaceSummary::default();
    (ws.workspace_id, ws.name, ws.cwd, ws.color_idx) = ("ws-1".into(), "Main".into(), "/home/demo".into(), 1);
    let regs = panels
        .into_iter()
        .map(|(pid, kind, term)| {
            let mut pn = SyncPanelRegistration::new(pid, "ws-1", pid, kind, Some(term.sync_handle()));
            pn.summary.title = pid.into();
            if term.child_exited() {
                pn.summary.attention = horizon_sync_protocol::Attention::Exited as i32;
            }
            pn
        })
        .collect();
    SyncNodeCatalog {
        workspaces: vec![ws],
        panels: regs,
        ..SyncNodeCatalog::default()
    }
}

pub(super) fn fast_pub_cfg(url: &str, token: &str, enable_conversation_sync: bool) -> SyncPublisherConfig {
    let mut cfg = SyncPublisherConfig::new(url, token, "dev-home", "node-home", "Home");
    (cfg.poll_interval, cfg.reconnect_min, cfg.reconnect_max) = (ms(15), ms(40), ms(200));
    cfg.enable_conversation_sync = enable_conversation_sync;
    cfg
}

fn fast_sub_cfg(
    url: &str,
    token: &str,
    db: std::path::PathBuf,
    dev_id: &str,
    role: SyncDeviceRole,
    enable_conversation_sync: bool,
) -> SyncSubscriberConfig {
    let mut cfg = SyncSubscriberConfig::new(url, SyncSubscriberAuth::bearer(token), db, dev_id, dev_id, role);
    (cfg.poll_interval, cfg.reconnect_min, cfg.reconnect_max) = (ms(15), ms(40), ms(200));
    cfg.enable_conversation_sync = enable_conversation_sync;
    cfg
}

fn issue_tok(hub: &HubHandle, id: &str, role: SyncDeviceRole, node: &str) -> String {
    hub.with_store(|s| s.issue_device(id, id, role, node, unix_now_ms()))
        .expect("issue")
        .bearer_token
        .to_string()
}

fn wait_until<T>(timeout: Duration, mut pred: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Some(val) = pred() {
            return val;
        }
        sleep(ms(15));
    }
    panic!("condition not met within {timeout:?}");
}

fn wait_board_panel(sub: &SyncSubscriber, panel_id: &str) {
    wait_until(Duration::from_secs(4), || {
        let b = sub.board_summary()?;
        b.panels.iter().any(|p| p.panel_id == panel_id).then_some(())
    });
}

fn wait_doc(
    sub: &SyncSubscriber,
    panel_id: &str,
    mut pred: impl FnMut(&ConversationDocument) -> bool,
) -> Arc<ConversationDocument> {
    wait_until(Duration::from_secs(5), || {
        let snap = sub.remote_conversation("node-home", panel_id)?;
        match snap.status {
            RemoteConversationStatus::Document(doc) if pred(&doc) => Some(doc),
            _ => None,
        }
    })
}

fn wait_fallback(
    sub: &SyncSubscriber,
    panel_id: &str,
    expected: SyncConversationFallbackReason,
) -> RemoteConversationSnapshot {
    wait_until(Duration::from_secs(4), || {
        let snap = sub.remote_conversation("node-home", panel_id)?;
        (snap.status == RemoteConversationStatus::Fallback(expected)).then_some(snap)
    })
}

pub(super) fn write_and_wait_text(term: &mut Terminal, bytes: &[u8], needle: &str) {
    term.write_input(bytes);
    let handle = term.sync_handle();
    let deadline = Instant::now() + ms(4_000);
    while Instant::now() < deadline {
        let _ = term.process_events();
        if handle.contains_output_text(needle) {
            sleep(ms(15));
            let _ = term.process_events();
            return;
        }
        sleep(ms(5));
    }
    panic!("terminal never received expected text {needle:?}");
}

fn doc_with_revision(doc: &ConversationDocument, revision: u64) -> ConversationDocument {
    ConversationDocument {
        revision,
        ..doc.clone()
    }
}

fn family_fixtures() -> Vec<(&'static str, SyncPanelKind, AgentKind, String, String)> {
    let opencode_step1 = concat!(
        "\r\n",
        "  \x1b[38;2;92;156;245m\u{2503}\x1b[38;2;255;255;255m\x1b[48;2;20;20;20m  Check tide-pool tests                               \x1b[49m\r\n",
        "\r\n",
        "     Running the suite now.\r\n",
    );
    vec![
        (
            "claude",
            SyncPanelKind::Claude,
            AgentKind::Claude,
            "\r\n\u{276f} Check tide-pool tests\r\n\r\n\u{23fa} Running the suite now.\r\n\u{203a} [image] ~/work/out/step1.png (12KB)\r\n".into(),
            "\r\n\u{23fa} All tests passed in tide-pool.\r\n\u{203a} [image] ~/work/out/step2.png (24KB)\r\n".into(),
        ),
        (
            "opencode",
            SyncPanelKind::OpenCode,
            AgentKind::OpenCode,
            opencode_step1.into(),
            "\r\n     All tests passed in tide-pool.\r\n".into(),
        ),
        (
            "agy",
            SyncPanelKind::Agy,
            AgentKind::Agy,
            "\r\n\x1b[1m> Check tide-pool tests\x1b[0m\r\n\r\n  Running the suite now.\r\n".into(),
            "\r\n  All tests passed in tide-pool.\r\n".into(),
        ),
    ]
}

#[test]
fn sync_conversation_streams_full_and_deltas_matching_home_for_all_reader_families() {
    let dir = tempdir().expect("tempdir");
    let hub = start_hub(&test_hub_config(dir.path().join("hub.sqlite"))).expect("hub");
    let url = format!("ws://{}/sync", hub.local_addr());
    let tok_home = issue_tok(&hub, "dev-home", SyncDeviceRole::Full, "node-home");
    let tok_away = issue_tok(&hub, "dev-away", SyncDeviceRole::Full, "");

    let mut publisher = SyncPublisher::start(fast_pub_cfg(&url, &tok_home, true)).expect("pub");
    let mut sub = SyncSubscriber::start(fast_sub_cfg(
        &url,
        &tok_away,
        dir.path().join("sub.sqlite"),
        "dev-away",
        SyncDeviceRole::Full,
        true,
    ))
    .expect("sub");

    for (pid, sync_kind, agent_kind, step1, step2) in family_fixtures() {
        let mut term = spawn_cat_terminal(dir.path());
        let mut tracker = ConversationScrollTracker::default();
        write_and_wait_text(&mut term, step1.as_bytes(), "Running the suite now.");
        let expected1 = home_doc_for(&term, agent_kind, &mut tracker, None);
        assert!(
            expected1.has_conversation_form,
            "{pid} step1 must have conversation form"
        );

        publisher.set_catalog(catalog_for(vec![(pid, sync_kind, &term)]));
        wait_board_panel(&sub, pid);
        sub.set_conversation_subscriptions(vec![SyncPanelRef {
            node_id: "node-home".into(),
            panel_id: pid.into(),
        }]);

        let away1 = wait_doc(&sub, pid, |d| {
            doc_with_revision(d, 0) == doc_with_revision(&expected1, 0)
        });
        assert_eq!(
            doc_with_revision(&away1, 0),
            doc_with_revision(&expected1, 0),
            "{pid} step1 whole document must match home"
        );
        if pid == "claude" {
            assert_eq!(away1.agent_sent_files, vec![AssetRef::new("~/work/out/step1.png")]);
        }

        // Stream second step -> delta arrives and matches home document.
        write_and_wait_text(&mut term, step2.as_bytes(), "All tests passed in tide-pool.");
        publisher.notify_output();
        let expected2 = home_doc_for(&term, agent_kind, &mut tracker, Some(&expected1));
        assert_ne!(
            doc_with_revision(&expected2, 0),
            doc_with_revision(&expected1, 0),
            "{pid} step2 must change document"
        );

        let away2 = wait_doc(&sub, pid, |d| {
            d.revision > away1.revision && doc_with_revision(d, 0) == doc_with_revision(&expected2, 0)
        });
        assert_eq!(
            doc_with_revision(&away2, 0),
            doc_with_revision(&expected2, 0),
            "{pid} step2 whole document must match home"
        );
        if pid == "claude" {
            assert_eq!(
                away2.agent_sent_files,
                vec![
                    AssetRef::new("~/work/out/step1.png"),
                    AssetRef::new("~/work/out/step2.png"),
                ]
            );
        }
        assert!(term.shutdown_with_timeout(ms(1_500)));
    }
    assert!(sub.shutdown(ms(1_500)));
    assert!(publisher.shutdown(ms(1_500)));
}

#[test]
fn sync_conversation_handles_2000_lines_two_receivers_and_revoke() {
    let dir = tempdir().expect("tempdir");
    let hub = start_hub(&test_hub_config(dir.path().join("hub.sqlite"))).expect("hub");
    let url = format!("ws://{}/sync", hub.local_addr());
    let tok_home = issue_tok(&hub, "dev-home", SyncDeviceRole::Full, "node-home");
    let tok_a = issue_tok(&hub, "dev-a", SyncDeviceRole::Full, "");
    let tok_b = issue_tok(&hub, "dev-b", SyncDeviceRole::ViewAndApprove, "");

    let mut term = spawn_cat_terminal(dir.path());
    let mut big_payload = String::new();
    for turn in 0..20usize {
        let _ = write!(
            big_payload,
            "\r\n\u{276f} Inspect tide-pool batch {turn}\r\n\r\n\u{23fa} Batch {turn} output:\r\n"
        );
        for line in 0..96usize {
            let idx = turn * 100 + line;
            let _ = write!(big_payload, "line-{idx:04}: tide-pool synthetic output\r\n");
        }
    }
    write_and_wait_text(&mut term, big_payload.as_bytes(), "line-1995");

    let mut publisher = SyncPublisher::start(fast_pub_cfg(&url, &tok_home, true)).expect("pub");
    publisher.set_catalog(catalog_for(vec![("pa-1", SyncPanelKind::Claude, &term)]));

    let mut sub_a = SyncSubscriber::start(fast_sub_cfg(
        &url,
        &tok_a,
        dir.path().join("sub_a.sqlite"),
        "dev-a",
        SyncDeviceRole::Full,
        true,
    ))
    .expect("sub a");
    let mut sub_b = SyncSubscriber::start(fast_sub_cfg(
        &url,
        &tok_b,
        dir.path().join("sub_b.sqlite"),
        "dev-b",
        SyncDeviceRole::ViewAndApprove,
        true,
    ))
    .expect("sub b");

    wait_board_panel(&sub_a, "pa-1");
    wait_board_panel(&sub_b, "pa-1");
    let sub_ref = vec![SyncPanelRef {
        node_id: "node-home".into(),
        panel_id: "pa-1".into(),
    }];
    sub_a.set_conversation_subscriptions(sub_ref.clone());
    let doc_a1 = wait_doc(&sub_a, "pa-1", |d| !d.blocks.is_empty());

    // Second receiver joins later and receives the same full document.
    sub_b.set_conversation_subscriptions(sub_ref);
    let second_doc = wait_doc(&sub_b, "pa-1", |d| *d == *doc_a1);
    assert_eq!(doc_a1, second_doc);

    // Revoke dev-b while subscribed -> dev-a continues receiving deltas unaffected.
    assert!(hub.revoke_device("dev-b").expect("revoke b"));
    write_and_wait_text(
        &mut term,
        "\r\n\u{23fa} After revoke update.\r\n".as_bytes(),
        "After revoke update.",
    );
    publisher.notify_output();
    let doc_a2 = wait_doc(&sub_a, "pa-1", |d| d.revision > doc_a1.revision);
    assert!(doc_a2.blocks.len() >= doc_a1.blocks.len());

    assert!(sub_a.shutdown(ms(1_500)));
    assert!(sub_b.shutdown(ms(1_500)));
    assert!(publisher.shutdown(ms(1_500)));
    assert!(term.shutdown_with_timeout(ms(1_500)));
}

#[test]
fn sync_conversation_reconnect_resume_known_and_unknown_base() {
    let dir = tempdir().expect("tempdir");
    let hub = start_hub(&test_hub_config(dir.path().join("hub.sqlite"))).expect("hub");
    let url = format!("ws://{}/sync", hub.local_addr());
    let tok_home = issue_tok(&hub, "dev-home", SyncDeviceRole::Full, "node-home");
    let tok_away = issue_tok(&hub, "dev-away", SyncDeviceRole::Full, "");

    let mut term = spawn_cat_terminal(dir.path());
    write_and_wait_text(
        &mut term,
        "\r\n\u{276f} Hello\r\n\r\n\u{23fa} Step one.\r\n".as_bytes(),
        "Step one.",
    );

    let mut publisher = SyncPublisher::start(fast_pub_cfg(&url, &tok_home, true)).expect("pub");
    publisher.set_catalog(catalog_for(vec![("pa-1", SyncPanelKind::Claude, &term)]));

    let mut sub = SyncSubscriber::start(fast_sub_cfg(
        &url,
        &tok_away,
        dir.path().join("sub1.sqlite"),
        "dev-away",
        SyncDeviceRole::Full,
        true,
    ))
    .expect("sub");
    wait_board_panel(&sub, "pa-1");
    sub.set_conversation_subscriptions(vec![SyncPanelRef {
        node_id: "node-home".into(),
        panel_id: "pa-1".into(),
    }]);
    let doc1 = wait_doc(&sub, "pa-1", |d| !d.blocks.is_empty());

    // Keep a second subscriber connected so the home keeps building revisions while sub1 is offline.
    let tok_keep = issue_tok(&hub, "dev-keep", SyncDeviceRole::Full, "");
    let mut sub_keep = SyncSubscriber::start(fast_sub_cfg(
        &url,
        &tok_keep,
        dir.path().join("sub_keep.sqlite"),
        "dev-keep",
        SyncDeviceRole::Full,
        true,
    ))
    .expect("sub keep");
    wait_board_panel(&sub_keep, "pa-1");
    sub_keep.set_conversation_subscriptions(vec![SyncPanelRef {
        node_id: "node-home".into(),
        panel_id: "pa-1".into(),
    }]);
    let _ = wait_doc(&sub_keep, "pa-1", |d| d.revision >= doc1.revision);

    // 1. Disconnect sub1, advance 1 revision (known base inside 16-rev history), reconnect -> converges!
    assert!(sub.shutdown(ms(1_500)));
    write_and_wait_text(&mut term, "\r\n\u{23fa} Step two.\r\n".as_bytes(), "Step two.");
    publisher.notify_output();
    let keep_doc2 = wait_doc(&sub_keep, "pa-1", |d| d.revision > doc1.revision);

    let mut sub_reconn = SyncSubscriber::start(fast_sub_cfg(
        &url,
        &tok_away,
        dir.path().join("sub1.sqlite"),
        "dev-away",
        SyncDeviceRole::Full,
        true,
    ))
    .expect("sub reconn");
    wait_board_panel(&sub_reconn, "pa-1");
    sub_reconn.set_conversation_subscriptions(vec![SyncPanelRef {
        node_id: "node-home".into(),
        panel_id: "pa-1".into(),
    }]);
    let reconn_doc = wait_doc(&sub_reconn, "pa-1", |d| *d == *keep_doc2);
    assert_eq!(reconn_doc, keep_doc2);
    assert!(sub_reconn.shutdown(ms(1_500)));

    // 2. Disconnect sub1 again, advance >16 revisions so base is evicted (unknown base), reconnect -> full resend converges!
    let mut prev_rev = keep_doc2.revision;
    for step in 0..18usize {
        let marker = format!("Evict step {step}.");
        write_and_wait_text(&mut term, format!("\r\n\u{23fa} {marker}\r\n").as_bytes(), &marker);
        publisher.notify_output();
        let next_doc = wait_doc(&sub_keep, "pa-1", |d| d.revision > prev_rev);
        prev_rev = next_doc.revision;
    }
    let keep_final = wait_doc(&sub_keep, "pa-1", |d| d.revision >= prev_rev);

    let mut sub_unknown = SyncSubscriber::start(fast_sub_cfg(
        &url,
        &tok_away,
        dir.path().join("sub1.sqlite"),
        "dev-away",
        SyncDeviceRole::Full,
        true,
    ))
    .expect("sub unknown base");
    wait_board_panel(&sub_unknown, "pa-1");
    sub_unknown.set_conversation_subscriptions(vec![SyncPanelRef {
        node_id: "node-home".into(),
        panel_id: "pa-1".into(),
    }]);
    let unknown_doc = wait_doc(&sub_unknown, "pa-1", |d| *d == *keep_final);
    assert_eq!(unknown_doc, keep_final);

    assert!(sub_unknown.shutdown(ms(1_500)));
    assert!(sub_keep.shutdown(ms(1_500)));
    assert!(publisher.shutdown(ms(1_500)));
    assert!(term.shutdown_with_timeout(ms(1_500)));
}

#[test]
fn sync_conversation_fallbacks_alt_screen_panel_close_flag_off_and_old_peer() {
    let dir = tempdir().expect("tempdir");
    let hub = start_hub(&test_hub_config(dir.path().join("hub.sqlite"))).expect("hub");
    let url = format!("ws://{}/sync", hub.local_addr());
    let tok_home = issue_tok(&hub, "dev-home", SyncDeviceRole::Full, "node-home");
    let tok_away = issue_tok(&hub, "dev-away", SyncDeviceRole::Full, "");
    let tok_old = issue_tok(&hub, "dev-old", SyncDeviceRole::Full, "");

    let mut agent_term = spawn_cat_terminal(dir.path());
    let mut shell_term = spawn_cat_terminal(dir.path());
    let mut plain_agent_term = spawn_cat_terminal(dir.path());
    let mut exiting_agent_term = spawn_shell_terminal(dir.path(), "exit 0".into());
    write_and_wait_text(
        &mut agent_term,
        "\r\n\u{276f} Hi\r\n\r\n\u{23fa} Hello from tide-pool.\r\n".as_bytes(),
        "Hello from tide-pool.",
    );
    write_and_wait_text(
        &mut plain_agent_term,
        b"plain banner text only\r\n",
        "plain banner text only",
    );
    wait_until(Duration::from_secs(3), || {
        let _ = exiting_agent_term.process_events();
        exiting_agent_term.child_exited().then_some(())
    });

    // 1. Flag off on home -> Unavailable fallback; old terminal mirror still works.
    let mut pub_off = SyncPublisher::start(fast_pub_cfg(&url, &tok_home, false)).expect("pub off");
    pub_off.set_catalog(catalog_for(vec![("pa-1", SyncPanelKind::Claude, &agent_term)]));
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
    sub.set_conversation_subscriptions(vec![SyncPanelRef {
        node_id: "node-home".into(),
        panel_id: "pa-1".into(),
    }]);
    assert!(!wait_fallback(&sub, "pa-1", SyncConversationFallbackReason::Unavailable).approval_open);
    assert!(pub_off.shutdown(ms(1_500)));

    // 2. Flag on -> document arrives; old peer without capability still mirrors terminal cleanly.
    let mut pub_on = SyncPublisher::start(fast_pub_cfg(&url, &tok_home, true)).expect("pub on");
    pub_on.set_catalog(catalog_for(vec![
        ("pa-1", SyncPanelKind::Claude, &agent_term),
        ("sh-1", SyncPanelKind::Shell, &shell_term),
        ("plain-1", SyncPanelKind::Claude, &plain_agent_term),
        ("exited-1", SyncPanelKind::Claude, &exiting_agent_term),
    ]));
    let mut old_sub = SyncSubscriber::start(fast_sub_cfg(
        &url,
        &tok_old,
        dir.path().join("old.sqlite"),
        "dev-old",
        SyncDeviceRole::Full,
        false,
    ))
    .expect("old sub");
    wait_board_panel(&old_sub, "pa-1");
    old_sub.set_visible_panels(vec![SyncPanelRef {
        node_id: "node-home".into(),
        panel_id: "pa-1".into(),
    }]);
    wait_until(Duration::from_secs(4), || {
        let m = old_sub.panel_mirror("node-home", "pa-1")?;
        m.screen()
            .into_iter()
            .flat_map(|s| &s.lines)
            .any(|l| l.contains("tide-pool"))
            .then_some(())
    });

    let _ = wait_doc(&sub, "pa-1", |d| !d.blocks.is_empty());

    // Shell panel -> NotAnAgent; plain agent -> NoConversationForm; exited agent -> AgentExited.
    sub.set_conversation_subscriptions(vec![
        panel_ref("pa-1"),
        panel_ref("sh-1"),
        panel_ref("plain-1"),
        panel_ref("exited-1"),
    ]);
    wait_fallback(&sub, "sh-1", SyncConversationFallbackReason::NotAnAgent);
    wait_fallback(&sub, "plain-1", SyncConversationFallbackReason::NoConversationForm);
    wait_fallback(&sub, "exited-1", SyncConversationFallbackReason::AgentExited);

    // Alternate screen -> AlternateScreen fallback; exit alt screen -> document resumes.
    write_and_drain(&mut agent_term, b"\x1b[?1049hfullscreen\r\n");
    pub_on.notify_output();
    wait_fallback(&sub, "pa-1", SyncConversationFallbackReason::AlternateScreen);

    write_and_drain(&mut agent_term, b"\x1b[?1049l");
    pub_on.notify_output();
    let _ = wait_doc(&sub, "pa-1", |d| !d.blocks.is_empty());

    // Panel close -> PanelClosed fallback.
    pub_on.set_catalog(catalog_for(vec![("sh-1", SyncPanelKind::Shell, &shell_term)]));
    wait_fallback(&sub, "pa-1", SyncConversationFallbackReason::PanelClosed);

    assert!(old_sub.shutdown(ms(1_500)));
    assert!(sub.shutdown(ms(1_500)));
    assert!(pub_on.shutdown(ms(1_500)));
    assert!(agent_term.shutdown_with_timeout(ms(1_500)));
    assert!(shell_term.shutdown_with_timeout(ms(1_500)));
    assert!(plain_agent_term.shutdown_with_timeout(ms(1_500)));
    assert!(exiting_agent_term.shutdown_with_timeout(ms(1_500)));
}

#[test]
fn sync_conversation_works_on_headless_home_service_and_hidden_panel() {
    let dir = tempdir().expect("tempdir");
    let mut home_cfg = SyncHomeConfig::new(dir.path().join("home"), "node-home", "Headless Home").with_port(0);
    home_cfg.poll_interval = ms(15);
    home_cfg.reconnect_min = ms(40);
    home_cfg.reconnect_max = ms(200);
    home_cfg.enable_conversation_sync = true;

    let mut home = SyncHomeService::start(home_cfg).expect("start headless home");
    let mut term = spawn_cat_terminal(dir.path());
    write_and_wait_text(
        &mut term,
        "\r\n\u{276f} Headless check\r\n\r\n\u{23fa} Headless answer from tide-pool.\r\n".as_bytes(),
        "Headless answer from tide-pool.",
    );
    home.set_catalog(catalog_for(vec![("pa-1", SyncPanelKind::Claude, &term)]));

    let code = home.create_code(SyncDeviceRole::Full).expect("create code");
    let url = home.loopback_ws_url();
    let mut sub_cfg = SyncSubscriberConfig::new(
        &url,
        SyncSubscriberAuth::pairing_code(&code.pairing_code),
        dir.path().join("away.sqlite"),
        "dev-away",
        "Away",
        SyncDeviceRole::Full,
    );
    (sub_cfg.poll_interval, sub_cfg.reconnect_min, sub_cfg.reconnect_max) = (ms(15), ms(40), ms(200));
    sub_cfg.enable_conversation_sync = true;

    let mut sub = SyncSubscriber::start(sub_cfg).expect("start away");
    wait_board_panel(&sub, "pa-1");
    sub.set_conversation_subscriptions(vec![SyncPanelRef {
        node_id: "node-home".into(),
        panel_id: "pa-1".into(),
    }]);
    let doc = wait_doc(&sub, "pa-1", |d| !d.blocks.is_empty());
    assert!(doc.has_conversation_form);

    assert!(sub.shutdown(ms(1_500)));
    home.stop(ms(2_000));
    assert!(term.shutdown_with_timeout(ms(1_500)));
}

type WriteLog = Arc<Mutex<Vec<(Instant, Vec<u8>)>>>;

fn observed_catalog_for(panel_id: &str, kind: SyncPanelKind, term: &Terminal) -> (SyncNodeCatalog, WriteLog) {
    let log: WriteLog = Arc::new(Mutex::new(Vec::new()));
    let log_cb = Arc::clone(&log);
    let handle = term.sync_handle().with_input_observer(Arc::new(move |bytes, at| {
        log_cb.lock().expect("write log lock").push((at, bytes.to_vec()));
    }));
    let mut ws = SyncWorkspaceSummary::default();
    (ws.workspace_id, ws.name, ws.cwd, ws.color_idx) = ("ws-1".into(), "Main".into(), "/home/demo".into(), 1);
    let mut pn = SyncPanelRegistration::new(panel_id, "ws-1", panel_id, kind, Some(handle));
    pn.summary.title = panel_id.into();
    (
        SyncNodeCatalog {
            workspaces: vec![ws],
            panels: vec![pn],
            ..SyncNodeCatalog::default()
        },
        log,
    )
}

#[test]
fn sync_conversation_composer_submit_bytes_arrive_identical_in_order_with_enter_delay() {
    let dir = tempdir().expect("tempdir");
    let capture_path = dir.path().join("captured.bin");
    let script = format!("stty -echo raw; exec cat > '{}'", capture_path.to_string_lossy());
    let mut term = spawn_shell_terminal(dir.path(), script);

    let hub = start_hub(&test_hub_config(dir.path().join("hub.sqlite"))).expect("hub");
    let url = format!("ws://{}/sync", hub.local_addr());
    let tok_home = issue_tok(&hub, "dev-home", SyncDeviceRole::Full, "node-home");
    let tok_away = issue_tok(&hub, "dev-away", SyncDeviceRole::Full, "");

    let mut publisher = SyncPublisher::start(fast_pub_cfg(&url, &tok_home, true)).expect("pub");
    let (catalog, write_log) = observed_catalog_for("pa-1", SyncPanelKind::Claude, &term);
    publisher.set_catalog(catalog);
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

    // Multi-line message with attachment + >16 KiB payload to exercise chunked RawBytes ordering.
    let long_line = "tide-pool ".repeat(2_000);
    let draft = format!("first line\nsecond line\n{long_line}");
    let attachments = vec![AssetRef::new("/home/demo/diagram.png")];
    let plan = plan_submit_bytes(&draft, &attachments).expect("plan submit bytes");
    let follow_up = plan.follow_up.as_ref().expect("follow-up enter");
    assert_eq!(follow_up.delay, PROMPT_SUBMIT_ENTER_DELAY);

    // Send initial bracketed-paste chunks and the follow-up CR via existing ClientInputPayload::RawBytes.
    for chunk in plan.initial.chunks(MAX_RAW_INPUT_BYTES) {
        sub.enqueue_input(
            "node-home",
            "pa-1",
            ClientInputPayload::RawBytes(chunk.to_vec()),
            DEFAULT_INPUT_TTL_MS,
        )
        .expect("send initial chunk");
    }
    let enter_seq = sub
        .enqueue_input(
            "node-home",
            "pa-1",
            ClientInputPayload::RawBytes(follow_up.bytes.clone()),
            DEFAULT_INPUT_TTL_MS,
        )
        .expect("send enter");

    let mut expected_total = plan.initial.clone();
    expected_total.extend_from_slice(&follow_up.bytes);
    wait_until(Duration::from_secs(4), || {
        let delivered = subscriber_input_outcome(&sub, enter_seq) == Some(SyncInputOutcome::Delivered);
        let data = std::fs::read(&capture_path).ok()?;
        (delivered && data.len() == expected_total.len()).then_some(())
    });

    let final_bytes = std::fs::read(&capture_path).expect("read final");
    assert_eq!(
        final_bytes, expected_total,
        "full composer submission must match byte-for-byte in order"
    );

    let writes = write_log.lock().expect("write log").clone();
    let paste_end_idx = writes
        .iter()
        .position(|(_, bytes)| bytes.ends_with(BRACKETED_PASTE_END))
        .expect("paste end write recorded");
    assert_eq!(
        writes.get(paste_end_idx + 1).map(|(_, b)| b.as_slice()),
        Some(SUBMIT_ENTER_BYTES),
        "follow-up Enter must be written immediately after the final paste chunk"
    );
    let paste_end_at = writes[paste_end_idx].0;
    let enter_at = writes[paste_end_idx + 1].0;
    assert!(
        enter_at.saturating_duration_since(paste_end_at) >= PROMPT_SUBMIT_ENTER_DELAY,
        "write-site gap between final paste chunk and Enter must be at least PROMPT_SUBMIT_ENTER_DELAY"
    );

    assert!(sub.shutdown(ms(1_500)));
    assert!(publisher.shutdown(ms(1_500)));
    assert!(term.shutdown_with_timeout(ms(1_500)));
}

fn test_model_change_action() -> SyncBoardAction {
    SyncBoardAction {
        action: Some(SyncBoardActionKind::SetAgentModel(SyncSetAgentModelAction {
            panel_id: "pa-1".into(),
            model_id: "claude-opus-5-5".into(),
            effort: "high".into(),
            ..Default::default()
        })),
    }
}

fn subscriber_input_outcome(sub: &SyncSubscriber, seq: u64) -> Option<SyncInputOutcome> {
    sub.input_records()
        .into_iter()
        .find(|r| r.input_seq == seq)
        .and_then(|r| r.outcome)
}

fn assert_composer_submit_during_hold(
    publisher: &mut SyncPublisher,
    sub: &SyncSubscriber,
    capture_path: &Path,
    write_log: &WriteLog,
    expected: &mut Vec<u8>,
) {
    let change_1 = sub
        .send_board_action("node-home", test_model_change_action())
        .expect("send change 1");
    let long_line = "tide-pool ".repeat(2_000);
    let draft_1 = format!("held first\nheld second\n{long_line}");
    let plan_1 = plan_submit_bytes(&draft_1, &[AssetRef::new("/home/demo/diagram.png")]).expect("plan 1");
    let follow_up_1 = plan_1.follow_up.as_ref().expect("follow-up 1");
    for chunk in plan_1.initial.chunks(MAX_RAW_INPUT_BYTES) {
        sub.enqueue_input(
            "node-home",
            "pa-1",
            ClientInputPayload::RawBytes(chunk.to_vec()),
            DEFAULT_INPUT_TTL_MS,
        )
        .expect("send held paste chunk");
    }
    let enter_1 = sub
        .enqueue_input(
            "node-home",
            "pa-1",
            ClientInputPayload::RawBytes(follow_up_1.bytes.clone()),
            DEFAULT_INPUT_TTL_MS,
        )
        .expect("send held enter");
    let after_1 = b"TRAILING-AFTER-HELD\n";
    let after_1_seq = sub
        .enqueue_input(
            "node-home",
            "pa-1",
            ClientInputPayload::RawBytes(after_1.to_vec()),
            DEFAULT_INPUT_TTL_MS,
        )
        .expect("send trailing");

    let mut taken_1 = Vec::new();
    wait_until(Duration::from_secs(20), || {
        taken_1.extend(publisher.take_board_actions());
        (!taken_1.is_empty()).then_some(())
    });
    assert_eq!(taken_1[0].input_seq, change_1);
    sleep(ms(150));
    assert!(
        write_log.lock().expect("write log").is_empty(),
        "held composer bytes must not be written to PTY before model change completes"
    );
    assert!(
        std::fs::read(capture_path).unwrap_or_default().is_empty(),
        "held composer bytes must not reach capture file before model change completes"
    );
    assert_eq!(subscriber_input_outcome(sub, enter_1), None);

    publisher.complete_board_action("dev-away", change_1, SyncInputOutcome::Delivered, "");
    expected.extend_from_slice(&plan_1.initial);
    expected.extend_from_slice(&follow_up_1.bytes);
    expected.extend_from_slice(after_1);
    wait_until(Duration::from_secs(20), || {
        let delivered = subscriber_input_outcome(sub, enter_1) == Some(SyncInputOutcome::Delivered)
            && subscriber_input_outcome(sub, after_1_seq) == Some(SyncInputOutcome::Delivered);
        let data = std::fs::read(capture_path).ok()?;
        (delivered && data.len() == expected.len()).then_some(())
    });

    assert_eq!(
        std::fs::read(capture_path).expect("read part 1"),
        *expected,
        "held paste, delayed Enter, and trailing bytes must arrive identical and in order"
    );

    let writes = write_log.lock().expect("write log").clone();
    let paste_end_idx = writes
        .iter()
        .position(|(_, bytes)| bytes.ends_with(BRACKETED_PASTE_END))
        .expect("held paste end write recorded");
    assert_eq!(
        writes.get(paste_end_idx + 1).map(|(_, b)| b.as_slice()),
        Some(SUBMIT_ENTER_BYTES),
        "held delayed Enter must be written immediately after the final paste chunk"
    );
    assert_eq!(
        writes.get(paste_end_idx + 2).map(|(_, b)| b.as_slice()),
        Some(after_1.as_slice()),
        "trailing input must be written after the delayed Enter"
    );
    let paste_end_at = writes[paste_end_idx].0;
    let enter_at = writes[paste_end_idx + 1].0;
    assert!(
        enter_at.saturating_duration_since(paste_end_at) >= PROMPT_SUBMIT_ENTER_DELAY,
        "held paste and delayed Enter must keep PROMPT_SUBMIT_ENTER_DELAY at the write site"
    );
}

fn assert_hold_between_paste_and_enter(
    publisher: &mut SyncPublisher,
    sub: &SyncSubscriber,
    capture_path: &Path,
    write_log: &WriteLog,
    expected: &mut Vec<u8>,
) {
    let start_writes = write_log.lock().expect("write log").len();
    let plan_2 = plan_submit_bytes("second prompt", &[]).expect("plan 2");
    let follow_up_2 = plan_2.follow_up.as_ref().expect("follow-up 2");
    sub.enqueue_input(
        "node-home",
        "pa-1",
        ClientInputPayload::RawBytes(plan_2.initial.clone()),
        DEFAULT_INPUT_TTL_MS,
    )
    .expect("send paste 2");
    expected.extend_from_slice(&plan_2.initial);
    wait_until(Duration::from_secs(20), || {
        let written = write_log.lock().expect("write log").len() > start_writes;
        written.then_some(())
    });

    let change_2 = sub
        .send_board_action("node-home", test_model_change_action())
        .expect("send change 2");
    let post_hold = b"POST-MODEL-CHANGE\n";
    let post_hold_seq = sub
        .enqueue_input(
            "node-home",
            "pa-1",
            ClientInputPayload::RawBytes(post_hold.to_vec()),
            DEFAULT_INPUT_TTL_MS,
        )
        .expect("send post-hold");
    sleep(ms(100));
    assert!(
        publisher.take_board_actions().is_empty(),
        "SetAgentModel must wait for the in-flight paste's delayed Enter"
    );

    let enter_2 = sub
        .enqueue_input(
            "node-home",
            "pa-1",
            ClientInputPayload::RawBytes(follow_up_2.bytes.clone()),
            DEFAULT_INPUT_TTL_MS,
        )
        .expect("send enter 2");
    expected.extend_from_slice(&follow_up_2.bytes);
    wait_until(Duration::from_secs(20), || {
        let delivered = subscriber_input_outcome(sub, enter_2) == Some(SyncInputOutcome::Delivered);
        let data = std::fs::read(capture_path).ok()?;
        (delivered && data.len() == expected.len()).then_some(())
    });
    assert_eq!(
        std::fs::read(capture_path).expect("read after enter 2"),
        *expected,
        "delayed Enter must complete the paste without waiting for SetAgentModel, while post-hold input stays held"
    );

    let mut taken_2 = Vec::new();
    wait_until(Duration::from_secs(20), || {
        taken_2.extend(publisher.take_board_actions());
        (!taken_2.is_empty()).then_some(())
    });
    assert_eq!(taken_2[0].input_seq, change_2);
    assert_eq!(subscriber_input_outcome(sub, post_hold_seq), None);

    publisher.complete_board_action("dev-away", change_2, SyncInputOutcome::Delivered, "");
    expected.extend_from_slice(post_hold);
    wait_until(Duration::from_secs(20), || {
        let delivered = subscriber_input_outcome(sub, post_hold_seq) == Some(SyncInputOutcome::Delivered);
        let data = std::fs::read(capture_path).ok()?;
        (delivered && data.len() == expected.len()).then_some(())
    });
    assert_eq!(
        std::fs::read(capture_path).expect("read final"),
        *expected,
        "post-hold input must arrive after SetAgentModel completes in exact byte order"
    );

    let writes = write_log.lock().expect("write log").clone();
    let part2_writes = &writes[start_writes..];
    assert_eq!(part2_writes.len(), 3, "expected paste, delayed Enter, and post-hold");
    assert!(part2_writes[0].1.ends_with(BRACKETED_PASTE_END));
    assert_eq!(part2_writes[1].1.as_slice(), SUBMIT_ENTER_BYTES);
    assert_eq!(part2_writes[2].1.as_slice(), post_hold);
    assert!(
        part2_writes[1].0.saturating_duration_since(part2_writes[0].0) >= PROMPT_SUBMIT_ENTER_DELAY,
        "in-flight paste and delayed Enter must keep PROMPT_SUBMIT_ENTER_DELAY at the write site"
    );
}

#[test]
fn sync_conversation_composer_submit_preserves_bytes_order_and_enter_delay_across_model_change_hold() {
    let dir = tempdir().expect("tempdir");
    let capture_path = dir.path().join("captured_hold.bin");
    let script = format!("stty -echo raw; exec cat > '{}'", capture_path.to_string_lossy());
    let mut term = spawn_shell_terminal(dir.path(), script);

    let hub = start_hub(&test_hub_config(dir.path().join("hub.sqlite"))).expect("hub");
    let url = format!("ws://{}/sync", hub.local_addr());
    let tok_home = issue_tok(&hub, "dev-home", SyncDeviceRole::Full, "node-home");
    let tok_away = issue_tok(&hub, "dev-away", SyncDeviceRole::Full, "");

    let mut publisher = SyncPublisher::start(fast_pub_cfg(&url, &tok_home, true)).expect("pub");
    let (catalog, write_log) = observed_catalog_for("pa-1", SyncPanelKind::Claude, &term);
    publisher.set_catalog(catalog);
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

    let mut expected = Vec::new();
    assert_composer_submit_during_hold(&mut publisher, &sub, &capture_path, &write_log, &mut expected);
    assert_hold_between_paste_and_enter(&mut publisher, &sub, &capture_path, &write_log, &mut expected);

    assert!(sub.shutdown(ms(5_000)));
    assert!(publisher.shutdown(ms(5_000)));
    assert!(term.shutdown_with_timeout(ms(5_000)));
}

fn doc_contains_text(doc: &ConversationDocument, needle: &str) -> bool {
    format!("{doc:?}").contains(needle)
}

#[test]
fn sync_conversation_home_restart_and_panel_id_reuse_with_away_attached() {
    let dir = tempdir().expect("tempdir");
    let hub = start_hub(&test_hub_config(dir.path().join("hub.sqlite"))).expect("hub");
    let url = format!("ws://{}/sync", hub.local_addr());
    let tok_home = issue_tok(&hub, "dev-home", SyncDeviceRole::Full, "node-home");
    let tok_away = issue_tok(&hub, "dev-away", SyncDeviceRole::ViewAndApprove, "");

    let mut term1 = spawn_cat_terminal(dir.path());
    write_and_wait_text(
        &mut term1,
        b"\r\n\xe2\x9d\xaf Old session question\r\n\r\n\xe2\x8f\xba Old answer turn 1\r\n",
        "Old answer turn 1",
    );

    let mut pub1 = SyncPublisher::start(fast_pub_cfg(&url, &tok_home, true)).expect("pub1");
    pub1.set_catalog(catalog_for(vec![("pa-1", SyncPanelKind::Claude, &term1)]));

    let mut sub = SyncSubscriber::start(fast_sub_cfg(
        &url,
        &tok_away,
        dir.path().join("sub.sqlite"),
        "dev-away",
        SyncDeviceRole::ViewAndApprove,
        true,
    ))
    .expect("sub");
    wait_board_panel(&sub, "pa-1");
    sub.set_conversation_subscriptions(vec![panel_ref("pa-1")]);

    let doc_a = wait_doc(&sub, "pa-1", |d| doc_contains_text(d, "Old answer turn 1"));
    // Advance revision past 1 so a restart at revision 1 would have been rejected as stale without epochs.
    for turn in 2..=4usize {
        sleep(ms(110));
        let marker = format!("Old answer turn {turn}");
        write_and_wait_text(&mut term1, format!("\r\n\u{23fa} {marker}\r\n").as_bytes(), &marker);
        pub1.notify_output();
        let _ = wait_doc(&sub, "pa-1", |d| doc_contains_text(d, &marker));
    }
    let snap_before_restart = sub.remote_conversation("node-home", "pa-1").expect("snap before");
    let epoch1 = snap_before_restart.stream_epoch;
    assert_ne!(epoch1, 0);
    assert!(doc_a.revision >= 1);

    // 1. Home restarts while away stays connected; hub replays (epoch1, last_revision).
    assert!(pub1.shutdown(ms(1_500)));
    assert!(term1.shutdown_with_timeout(ms(1_500)));

    let mut term2 = spawn_cat_terminal(dir.path());
    write_and_wait_text(
        &mut term2,
        b"\r\n\xe2\x9d\xaf Fresh home question\r\n\r\n\xe2\x8f\xba Fresh home answer after restart\r\n",
        "Fresh home answer after restart",
    );
    let mut pub2 = SyncPublisher::start(fast_pub_cfg(&url, &tok_home, true)).expect("pub2");
    pub2.set_catalog(catalog_for(vec![("pa-1", SyncPanelKind::Claude, &term2)]));

    let doc_after_restart = wait_doc(&sub, "pa-1", |d| {
        doc_contains_text(d, "Fresh home answer after restart")
    });
    let snap_after_restart = sub.remote_conversation("node-home", "pa-1").expect("snap after");
    let epoch2 = snap_after_restart.stream_epoch;
    assert_ne!(epoch2, 0);
    assert_ne!(epoch2, epoch1, "home restart must start a new stream_epoch");
    assert!(!snap_after_restart.needs_resync);
    assert!(!doc_contains_text(&doc_after_restart, "Old answer turn 1"));

    // 2. Panel closed and replaced by a new panel with the SAME panel_id ("pa-1").
    let mut term3 = spawn_cat_terminal(dir.path());
    write_and_wait_text(
        &mut term3,
        b"\r\n\xe2\x9d\xaf Reused panel id question\r\n\r\n\xe2\x8f\xba Reused panel id answer\r\n",
        "Reused panel id answer",
    );
    pub2.set_catalog(catalog_for(vec![("pa-1", SyncPanelKind::Claude, &term3)]));
    pub2.notify_output();

    let doc_reused = wait_doc(&sub, "pa-1", |d| doc_contains_text(d, "Reused panel id answer"));
    let snap_reused = sub.remote_conversation("node-home", "pa-1").expect("snap reused");
    assert_ne!(snap_reused.stream_epoch, epoch2, "reused panel id must rotate epoch");
    assert!(!snap_reused.needs_resync);
    assert!(!doc_contains_text(&doc_reused, "Fresh home answer after restart"));

    assert!(sub.shutdown(ms(1_500)));
    assert!(pub2.shutdown(ms(1_500)));
    assert!(term2.shutdown_with_timeout(ms(1_500)));
    assert!(term3.shutdown_with_timeout(ms(1_500)));
}

#[test]
fn sync_conversation_hub_restart_and_both_restart_converge() {
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("hub.sqlite");
    let hub1 = start_hub(&test_hub_config(db_path.clone())).expect("hub1");
    let hub_addr = hub1.local_addr();
    let url = format!("ws://{hub_addr}/sync");
    let tok_home = issue_tok(&hub1, "dev-home", SyncDeviceRole::Full, "node-home");
    let tok_away = issue_tok(&hub1, "dev-away", SyncDeviceRole::ViewAndApprove, "");

    let mut term = spawn_cat_terminal(dir.path());
    write_and_wait_text(
        &mut term,
        b"\r\n\xe2\x9d\xaf Before hub restart\r\n\r\n\xe2\x8f\xba Answer before hub restart\r\n",
        "Answer before hub restart",
    );

    let mut publisher = SyncPublisher::start(fast_pub_cfg(&url, &tok_home, true)).expect("pub");
    publisher.set_catalog(catalog_for(vec![("pa-1", SyncPanelKind::Claude, &term)]));
    let mut sub = SyncSubscriber::start(fast_sub_cfg(
        &url,
        &tok_away,
        dir.path().join("sub.sqlite"),
        "dev-away",
        SyncDeviceRole::ViewAndApprove,
        true,
    ))
    .expect("sub");
    wait_board_panel(&sub, "pa-1");
    sub.set_conversation_subscriptions(vec![panel_ref("pa-1")]);
    let _ = wait_doc(&sub, "pa-1", |d| doc_contains_text(d, "Answer before hub restart"));
    let epoch1 = sub
        .remote_conversation("node-home", "pa-1")
        .expect("snap1")
        .stream_epoch;

    // 1. Restart the hub on the same port and store while home and away stay running.
    drop(hub1);
    sleep(ms(150));
    let mut cfg2 = HubConfig::loopback_default(db_path);
    cfg2.bind = hub_addr;
    let _hub2 = start_hub(&cfg2).expect("hub2");

    write_and_wait_text(
        &mut term,
        b"\r\n\xe2\x8f\xba Answer after hub restart\r\n",
        "Answer after hub restart",
    );
    publisher.notify_output();
    let _ = wait_doc(&sub, "pa-1", |d| doc_contains_text(d, "Answer after hub restart"));
    let epoch2 = sub
        .remote_conversation("node-home", "pa-1")
        .expect("snap2")
        .stream_epoch;
    assert_ne!(epoch2, 0);
    assert_ne!(epoch2, epoch1, "hub restart resets publisher and starts a new epoch");

    // 2. Both home and away restart against the running hub.
    assert!(sub.shutdown(ms(1_500)));
    assert!(publisher.shutdown(ms(1_500)));
    assert!(term.shutdown_with_timeout(ms(1_500)));

    let mut term2 = spawn_cat_terminal(dir.path());
    write_and_wait_text(
        &mut term2,
        b"\r\n\xe2\x9d\xaf After both restart\r\n\r\n\xe2\x8f\xba Answer after both restart\r\n",
        "Answer after both restart",
    );
    let mut pub2 = SyncPublisher::start(fast_pub_cfg(&url, &tok_home, true)).expect("pub2");
    pub2.set_catalog(catalog_for(vec![("pa-1", SyncPanelKind::Claude, &term2)]));
    let mut sub2 = SyncSubscriber::start(fast_sub_cfg(
        &url,
        &tok_away,
        dir.path().join("sub2.sqlite"),
        "dev-away",
        SyncDeviceRole::ViewAndApprove,
        true,
    ))
    .expect("sub2");
    wait_board_panel(&sub2, "pa-1");
    sub2.set_conversation_subscriptions(vec![panel_ref("pa-1")]);
    let _ = wait_doc(&sub2, "pa-1", |d| doc_contains_text(d, "Answer after both restart"));
    let epoch3 = sub2
        .remote_conversation("node-home", "pa-1")
        .expect("snap3")
        .stream_epoch;
    assert_ne!(epoch3, 0);
    assert_ne!(epoch3, epoch2);

    assert!(sub2.shutdown(ms(1_500)));
    assert!(pub2.shutdown(ms(1_500)));
    assert!(term2.shutdown_with_timeout(ms(1_500)));
}

#[test]
fn sync_conversation_measure_wire_bytes_cpu_and_latency() {
    let dir = tempdir().expect("tempdir");
    let hub = start_hub(&test_hub_config(dir.path().join("hub.sqlite"))).expect("hub");
    let url = format!("ws://{}/sync", hub.local_addr());
    let tok_home = issue_tok(&hub, "dev-home", SyncDeviceRole::Full, "node-home");
    let tok_away = issue_tok(&hub, "dev-away", SyncDeviceRole::Full, "");

    let mut term = spawn_cat_terminal(dir.path());
    let mut initial =
        String::from("\r\n\u{276f} Explain the sync protocol in tide-pool\r\n\r\n\u{23fa} Here is the overview:\r\n");
    for i in 0..40usize {
        let _ = write!(
            initial,
            "Paragraph {i}: structured output for the conversation stream.\r\n"
        );
    }
    write_and_wait_text(&mut term, initial.as_bytes(), "Paragraph 39:");

    let mut tracker = ConversationScrollTracker::default();
    let doc1 = home_doc_for(&term, AgentKind::Claude, &mut tracker, None);
    let full_chunks = conversation_full_chunks_from_document("node-home", "pa-1", 0, 1, &doc1).expect("full");
    let full_wire_bytes: usize = full_chunks
        .iter()
        .map(|c| {
            encode_envelope(&SyncEnvelope {
                payload: Some(EnvelopePayload::ConversationFull(c.clone())),
            })
            .expect("encode")
            .len()
        })
        .sum();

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
    sub.set_conversation_subscriptions(vec![SyncPanelRef {
        node_id: "node-home".into(),
        panel_id: "pa-1".into(),
    }]);
    let away1 = wait_doc(&sub, "pa-1", |d| !d.blocks.is_empty());

    // Stream typical incremental token chunks and take best of 3 samples for end-to-end latency.
    let mut last_rev = away1.revision;
    let mut best_e2e_latency = Duration::MAX;
    for sample in 0..3usize {
        sleep(ms(110));
        let line = format!("Streaming sample {sample} in tide-pool.");
        let t_emit = Instant::now();
        write_and_wait_text(&mut term, format!("\r\n\u{23fa} {line}\r\n").as_bytes(), &line);
        publisher.notify_output();
        let away_next = wait_doc(&sub, "pa-1", |d| d.revision > last_rev);
        best_e2e_latency = best_e2e_latency.min(t_emit.elapsed());
        last_rev = away_next.revision;
    }

    let doc2 = home_doc_for(&term, AgentKind::Claude, &mut tracker, Some(&doc1));
    let mut best_cpu = Duration::MAX;
    let mut delta_wire_bytes = 0usize;
    for _ in 0..5 {
        let t0 = Instant::now();
        let diff = changed_blocks(&doc1, &doc2);
        let wire_delta = conversation_delta_from_diff("node-home", "pa-1", 0, 1, &doc1, &doc2, &diff)
            .expect("delta")
            .expect("fits");
        delta_wire_bytes = encode_envelope(&SyncEnvelope {
            payload: Some(EnvelopePayload::ConversationDelta(wire_delta)),
        })
        .expect("encode")
        .len();
        best_cpu = best_cpu.min(t0.elapsed());
    }
    assert!(
        delta_wire_bytes < full_wire_bytes,
        "delta ({delta_wire_bytes} B) must be smaller than full ({full_wire_bytes} B)"
    );
    println!(
        "MEASUREMENTS: full_wire_bytes={full_wire_bytes} delta_wire_bytes={delta_wire_bytes} cpu_per_delta_us={} e2e_latency_ms={}",
        best_cpu.as_micros(),
        best_e2e_latency.as_millis()
    );

    assert!(sub.shutdown(ms(1_500)));
    assert!(publisher.shutdown(ms(1_500)));
    assert!(term.shutdown_with_timeout(ms(1_500)));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HubCapMode {
    None,
    V1Only,
    V1AndEpoch,
}

fn run_capability_matrix_cell(
    dir: &Path,
    term: &mut Terminal,
    cell_idx: usize,
    hub_mode: HubCapMode,
    home_enabled: bool,
    away_enabled: bool,
) {
    let mut hub_cfg = test_hub_config(dir.join(format!("hub-cell-{cell_idx}.sqlite")));
    hub_cfg = match hub_mode {
        HubCapMode::None => {
            hub_cfg.with_welcome_capabilities_override(vec!["line_log_v2".into(), "paged_scrollback_v2".into()])
        }
        HubCapMode::V1Only => hub_cfg.with_welcome_capabilities_override(vec![
            "line_log_v2".into(),
            "paged_scrollback_v2".into(),
            CAPABILITY_CONVERSATION_V1.into(),
        ]),
        HubCapMode::V1AndEpoch => hub_cfg,
    };
    let hub = start_hub(&hub_cfg).expect("hub");
    let url = format!("ws://{}/sync", hub.local_addr());
    let tok_home = issue_tok(&hub, "dev-home", SyncDeviceRole::Full, "node-home");
    let tok_away = issue_tok(&hub, "dev-away", SyncDeviceRole::Full, "");

    let mut publisher = SyncPublisher::start(fast_pub_cfg(&url, &tok_home, home_enabled)).expect("publisher");
    publisher.set_catalog(catalog_for(vec![("pa-1", SyncPanelKind::Claude, term)]));

    let mut sub = SyncSubscriber::start(fast_sub_cfg(
        &url,
        &tok_away,
        dir.join(format!("sub-cell-{cell_idx}.sqlite")),
        "dev-away",
        SyncDeviceRole::Full,
        away_enabled,
    ))
    .expect("subscriber");
    wait_board_panel(&sub, "pa-1");
    sub.set_visible_panels(vec![panel_ref("pa-1")]);
    sub.set_conversation_subscriptions(vec![panel_ref("pa-1")]);

    // Terminal mirror must work in every cell of the matrix.
    let marker = format!("cell-{cell_idx}-mirror-ok");
    write_and_wait_text(term, format!("\r\n\u{23fa} {marker}\r\n").as_bytes(), &marker);
    publisher.notify_output();
    wait_until(Duration::from_secs(4), || {
        let m = sub.panel_mirror("node-home", "pa-1")?;
        m.screen()
            .into_iter()
            .flat_map(|s| &s.lines)
            .any(|l| l.contains(&marker))
            .then_some(())
    });

    match (hub_mode, home_enabled, away_enabled) {
        (HubCapMode::V1AndEpoch, true, true) => {
            assert!(sub.hub_supports_conversation());
            let doc = wait_doc(&sub, "pa-1", |d| !d.blocks.is_empty());
            assert!(doc.revision > 0);
            assert!(hub.received_home_conversation_frame_count() > 0);
        }
        (HubCapMode::V1AndEpoch, false, true) => {
            assert!(sub.hub_supports_conversation());
            wait_fallback(&sub, "pa-1", SyncConversationFallbackReason::Unavailable);
            assert_eq!(hub.received_home_conversation_frame_count(), 0);
            let frames_after_fb = hub.received_conversation_frame_count();
            let marker2 = format!("cell-{cell_idx}-no-retry");
            write_and_wait_text(term, format!("\r\n\u{23fa} {marker2}\r\n").as_bytes(), &marker2);
            publisher.notify_output();
            wait_until(Duration::from_secs(4), || {
                let m = sub.panel_mirror("node-home", "pa-1")?;
                m.screen()
                    .into_iter()
                    .flat_map(|s| &s.lines)
                    .any(|l| l.contains(&marker2))
                    .then_some(())
            });
            assert_eq!(hub.received_conversation_frame_count(), frames_after_fb);
        }
        _ => {
            assert!(!sub.hub_supports_conversation());
            assert!(sub.remote_conversation("node-home", "pa-1").is_none());
            assert_eq!(hub.received_conversation_frame_count(), 0);
            assert!(sub.is_online());
            assert!(publisher.is_online());
        }
    }

    assert!(sub.shutdown(ms(1_500)));
    assert!(publisher.shutdown(ms(1_500)));
    drop(hub);
}

#[test]
fn sync_conversation_capability_negotiation_matrix() {
    let dir = tempdir().expect("tempdir");
    let mut term = spawn_cat_terminal(dir.path());
    write_and_wait_text(
        &mut term,
        "\r\n\u{276f} Hi\r\n\r\n\u{23fa} Hello from tide-pool.\r\n".as_bytes(),
        "Hello from tide-pool.",
    );

    let mut cell_idx = 0usize;
    for hub_mode in [HubCapMode::None, HubCapMode::V1Only, HubCapMode::V1AndEpoch] {
        for home_enabled in [false, true] {
            for away_enabled in [false, true] {
                cell_idx += 1;
                run_capability_matrix_cell(dir.path(), &mut term, cell_idx, hub_mode, home_enabled, away_enabled);
            }
        }
    }

    assert!(term.shutdown_with_timeout(ms(1_500)));
}

#[test]
fn sync_conversation_streams_full_deltas_and_forced_resync_through_simulated_link() {
    let dir = tempdir().expect("tempdir");
    let hub = start_hub(&test_hub_config(dir.path().join("hub.sqlite"))).expect("hub");
    let url = format!("ws://{}/sync", hub.local_addr());
    let tok_home = issue_tok(&hub, "dev-home", SyncDeviceRole::Full, "node-home");
    let tok_away = issue_tok(&hub, "dev-away", SyncDeviceRole::Full, "");

    let mut term = spawn_cat_terminal(dir.path());
    let mut tracker = ConversationScrollTracker::default();
    let step1 = "\r\n\u{276f} Check tide-pool over slow link\r\n\r\n\u{23fa} Initial answer.\r\n";
    write_and_wait_text(&mut term, step1.as_bytes(), "Initial answer.");
    let expected1 = home_doc_for(&term, AgentKind::Claude, &mut tracker, None);
    assert!(expected1.has_conversation_form);

    let mut publisher = SyncPublisher::start(fast_pub_cfg(&url, &tok_home, true)).expect("pub");
    publisher.set_catalog(catalog_for(vec![("pa-1", SyncPanelKind::Claude, &term)]));

    let mut sub = SyncSubscriber::start(fast_sub_cfg(
        &url,
        &tok_away,
        dir.path().join("sub-sim.sqlite"),
        "dev-away",
        SyncDeviceRole::Full,
        true,
    ))
    .expect("sub");

    // Route the subscriber through the mid-haul simulated link (50 ms +- 10 ms each way, 0.5% loss).
    sub.set_simulated_link(Some(
        SimulatedLinkRequest::new(ProfileName::MidHaul)
            .with_duration(Duration::from_secs(120))
            .with_seed(1),
    ));
    wait_until(Duration::from_secs(6), || {
        let active = sub
            .simulated_link()
            .is_some_and(|s| s.profile() == Some(ProfileName::MidHaul));
        let has_panel = sub
            .board_summary()
            .is_some_and(|b| b.panels.iter().any(|p| p.panel_id == "pa-1"));
        (sub.is_online() && active && has_panel).then_some(())
    });

    // 1. Full document arrives over the simulated link.
    sub.set_conversation_subscriptions(vec![panel_ref("pa-1")]);
    let away1 = wait_doc(&sub, "pa-1", |d| {
        doc_with_revision(d, 0) == doc_with_revision(&expected1, 0)
    });
    assert_eq!(doc_with_revision(&away1, 0), doc_with_revision(&expected1, 0));

    // 2. Delta arrives over the simulated link.
    write_and_wait_text(
        &mut term,
        "\r\n\u{23fa} Delta over simulated link.\r\n".as_bytes(),
        "Delta over simulated link.",
    );
    publisher.notify_output();
    let expected2 = home_doc_for(&term, AgentKind::Claude, &mut tracker, Some(&expected1));
    let away2 = wait_doc(&sub, "pa-1", |d| {
        d.revision > away1.revision && doc_with_revision(d, 0) == doc_with_revision(&expected2, 0)
    });
    assert_eq!(doc_with_revision(&away2, 0), doc_with_revision(&expected2, 0));
    let epoch_before = sub
        .remote_conversation("node-home", "pa-1")
        .expect("snapshot before resync")
        .stream_epoch;

    // 3. Force a resync by restarting the home publisher (rotates stream_epoch) while the simulated link stays active.
    assert!(publisher.shutdown(ms(1_500)));
    write_and_wait_text(
        &mut term,
        "\r\n\u{23fa} After forced resync.\r\n".as_bytes(),
        "After forced resync.",
    );
    let mut fresh_tracker = ConversationScrollTracker::default();
    let expected3 = home_doc_for(&term, AgentKind::Claude, &mut fresh_tracker, None);
    let mut publisher2 = SyncPublisher::start(fast_pub_cfg(&url, &tok_home, true)).expect("pub 2");
    publisher2.set_catalog(catalog_for(vec![("pa-1", SyncPanelKind::Claude, &term)]));

    let away3 = wait_doc(&sub, "pa-1", |d| {
        let ep_changed = sub
            .remote_conversation("node-home", "pa-1")
            .is_some_and(|s| s.stream_epoch != 0 && s.stream_epoch != epoch_before);
        ep_changed && doc_with_revision(d, 0) == doc_with_revision(&expected3, 0)
    });
    assert_eq!(doc_with_revision(&away3, 0), doc_with_revision(&expected3, 0));
    assert_eq!(
        sub.simulated_link()
            .and_then(horizon_core::sync::SimulatedLinkStatus::profile),
        Some(ProfileName::MidHaul),
        "simulated link must remain active across full, delta, and forced resync"
    );

    assert!(sub.shutdown(ms(1_500)));
    assert!(publisher2.shutdown(ms(1_500)));
    assert!(term.shutdown_with_timeout(ms(1_500)));
}

#[test]
fn sync_conversation_home_restart_before_first_catalog_defers_subscribe() {
    let dir = tempdir().expect("tempdir");
    let hub = start_hub(&test_hub_config(dir.path().join("hub.sqlite"))).expect("start hub");
    let url = format!("ws://{}/sync", hub.local_addr());
    let tok_home = issue_tok(&hub, "dev-home", SyncDeviceRole::Full, "node-home");
    let tok_away = issue_tok(&hub, "dev-away", SyncDeviceRole::Full, "");

    let mut term = spawn_cat_terminal(dir.path());
    write_and_wait_text(
        &mut term,
        b"\x1b[2J\x1b[H\xe2\x9d\xaf Before restart\r\n\r\n\xe2\x8f\xba Reply before restart.\r\n",
        "Reply before restart.",
    );
    let mut tracker = ConversationScrollTracker::default();
    let expected1 = home_doc_for(&term, AgentKind::Claude, &mut tracker, None);

    let mut pub1 = SyncPublisher::start(fast_pub_cfg(&url, &tok_home, true)).expect("pub1");
    pub1.set_catalog(catalog_for(vec![("p-defer", SyncPanelKind::Claude, &term)]));

    let mut sub = SyncSubscriber::start(fast_sub_cfg(
        &url,
        &tok_away,
        dir.path().join("away.sqlite"),
        "dev-away",
        SyncDeviceRole::Full,
        true,
    ))
    .expect("sub");
    wait_until(ms(4_000), || {
        let has_panel = sub
            .board_summary()
            .is_some_and(|b| b.panels.iter().any(|p| p.panel_id == "p-defer"));
        (sub.is_online() && has_panel).then_some(())
    });

    sub.set_conversation_subscriptions(vec![panel_ref("p-defer")]);
    let away1 = wait_doc(&sub, "p-defer", |d| {
        doc_with_revision(d, 0) == doc_with_revision(&expected1, 0)
    });
    assert_eq!(doc_with_revision(&away1, 0), doc_with_revision(&expected1, 0));
    let epoch_before = sub
        .remote_conversation("node-home", "p-defer")
        .expect("snapshot before restart")
        .stream_epoch;

    // Restart home and let SyncPublisher connect to the hub BEFORE set_catalog is called,
    // reproducing real desktop startup where the hub replays ConversationSubscribe before
    // the first UI frame publishes the restored board catalog.
    assert!(pub1.shutdown(ms(1_500)));
    write_and_wait_text(
        &mut term,
        b"\r\n\xe2\x8f\xba Reply after deferred catalog.\r\n",
        "Reply after deferred catalog.",
    );
    let mut fresh_tracker = ConversationScrollTracker::default();
    let expected2 = home_doc_for(&term, AgentKind::Claude, &mut fresh_tracker, None);

    let mut pub2 = SyncPublisher::start(fast_pub_cfg(&url, &tok_home, true)).expect("pub2");
    wait_until(ms(3_000), || pub2.is_online().then_some(()));
    sleep(ms(150));

    // Must not have prematurely rejected the replayed subscription with PanelClosed.
    let snap_while_loading = sub.remote_conversation("node-home", "p-defer").expect("snap");
    assert_ne!(
        snap_while_loading.status,
        RemoteConversationStatus::Fallback(SyncConversationFallbackReason::PanelClosed),
        "replayed subscribe before first catalog must not emit premature PanelClosed"
    );

    // Once the first catalog arrives, the deferred subscribe activates and converges cleanly.
    pub2.set_catalog(catalog_for(vec![("p-defer", SyncPanelKind::Claude, &term)]));
    let away2 = wait_doc(&sub, "p-defer", |d| {
        let ep_changed = sub
            .remote_conversation("node-home", "p-defer")
            .is_some_and(|s| s.stream_epoch != 0 && s.stream_epoch != epoch_before);
        ep_changed && doc_with_revision(d, 0) == doc_with_revision(&expected2, 0)
    });
    assert_eq!(doc_with_revision(&away2, 0), doc_with_revision(&expected2, 0));

    assert!(sub.shutdown(ms(1_500)));
    assert!(pub2.shutdown(ms(1_500)));
    assert!(term.shutdown_with_timeout(ms(1_500)));
}

#[test]
fn sync_conversation_disconnected_and_revoked_while_deferred_do_not_subscribe_at_flush() {
    let dir = tempdir().expect("tempdir");
    let hub = start_hub(&test_hub_config(dir.path().join("hub.sqlite"))).expect("start hub");
    let url = format!("ws://{}/sync", hub.local_addr());
    let tok_home = issue_tok(&hub, "dev-home", SyncDeviceRole::Full, "node-home");
    let tok_a = issue_tok(&hub, "dev-away-a", SyncDeviceRole::Full, "");
    let tok_b = issue_tok(&hub, "dev-away-b", SyncDeviceRole::Full, "");

    let mut term = spawn_cat_terminal(dir.path());
    write_and_wait_text(
        &mut term,
        b"\x1b[2J\x1b[H\xe2\x9d\xaf Before defer\r\n\r\n\xe2\x8f\xba Reply before defer.\r\n",
        "Reply before defer.",
    );
    let mut tracker = ConversationScrollTracker::default();
    let expected1 = home_doc_for(&term, AgentKind::Claude, &mut tracker, None);

    let mut pub1 = SyncPublisher::start(fast_pub_cfg(&url, &tok_home, true)).expect("pub1");
    pub1.set_catalog(catalog_for(vec![("p-defer", SyncPanelKind::Claude, &term)]));

    let mut sub_a = SyncSubscriber::start(fast_sub_cfg(
        &url,
        &tok_a,
        dir.path().join("away-a.sqlite"),
        "dev-away-a",
        SyncDeviceRole::Full,
        true,
    ))
    .expect("sub_a");
    let mut sub_b = SyncSubscriber::start(fast_sub_cfg(
        &url,
        &tok_b,
        dir.path().join("away-b.sqlite"),
        "dev-away-b",
        SyncDeviceRole::Full,
        true,
    ))
    .expect("sub_b");
    for sub in [&sub_a, &sub_b] {
        wait_until(ms(4_000), || {
            let has_panel = sub
                .board_summary()
                .is_some_and(|b| b.panels.iter().any(|p| p.panel_id == "p-defer"));
            (sub.is_online() && has_panel).then_some(())
        });
        sub.set_conversation_subscriptions(vec![panel_ref("p-defer")]);
        let doc = wait_doc(sub, "p-defer", |d| {
            doc_with_revision(d, 0) == doc_with_revision(&expected1, 0)
        });
        assert_eq!(doc_with_revision(&doc, 0), doc_with_revision(&expected1, 0));
    }

    // Restart home and connect before publishing the first catalog so the hub replays both
    // ConversationSubscribe frames into the deferred buffer.
    assert!(pub1.shutdown(ms(1_500)));
    let mut pub2 = SyncPublisher::start(fast_pub_cfg(&url, &tok_home, true)).expect("pub2");
    wait_until(ms(3_000), || pub2.is_online().then_some(()));
    sleep(ms(150));

    // Disconnect sub_a and revoke sub_b while their subscribes are still deferred.
    assert!(sub_a.shutdown(ms(1_500)));
    assert!(hub.revoke_device("dev-away-b").expect("revoke b"));
    wait_until(ms(3_000), || (!sub_b.is_online()).then_some(()));
    sleep(ms(150));

    let home_frames_before = hub.received_home_conversation_frame_count();

    // Publish the first catalog and advance terminal output: neither gone subscriber may
    // receive an active subscription at flush, so the home must emit zero conversation frames.
    pub2.set_catalog(catalog_for(vec![("p-defer", SyncPanelKind::Claude, &term)]));
    write_and_wait_text(
        &mut term,
        b"\r\n\xe2\x8f\xba Reply after gone subscribers.\r\n",
        "Reply after gone subscribers.",
    );
    sleep(ms(300));
    assert_eq!(
        hub.received_home_conversation_frame_count(),
        home_frames_before,
        "disconnected and revoked subscribers must not activate deferred subscriptions at flush"
    );

    assert!(sub_b.shutdown(ms(1_500)));
    assert!(pub2.shutdown(ms(1_500)));
    assert!(term.shutdown_with_timeout(ms(1_500)));
}

const CLAUDE_PERMISSION_PROMPT_SCREEN: &str = concat!(
    "\r\n",
    "\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\r\n",
    " Bash command\r\n",
    "\r\n",
    "  rm -rf build_dir\r\n",
    "  Remove stale build output\r\n",
    "\r\n",
    " Do you want to proceed?\r\n",
    "\u{276f} 1. Yes\r\n",
    "  2. Yes, and don't ask again for rm commands in /home/demo/tide-pool\r\n",
    "  3. No\r\n",
    "\r\n",
    "Esc to cancel \u{00b7} Tab to amend\r\n",
);

fn spawn_screen_driven_terminal(dir: &Path) -> (Terminal, std::path::PathBuf) {
    let screen_path = dir.join("screen.out");
    std::fs::write(&screen_path, b"__READY__\r\n").expect("init screen file");
    let script = format!(
        "stty -echo raw; tail -f -n +1 '{}' & tail_pid=$!; trap 'kill $tail_pid 2>/dev/null' EXIT; exec cat >/dev/null",
        screen_path.to_string_lossy()
    );
    let mut term = spawn_shell_terminal(dir, script);
    let handle = term.sync_handle();
    let deadline = Instant::now() + ms(4_000);
    while Instant::now() < deadline {
        let _ = term.process_events();
        if handle.contains_output_text("__READY__") {
            let _ = term.process_events();
            return (term, screen_path);
        }
        sleep(ms(5));
    }
    panic!("screen-driven terminal never became ready");
}

fn append_screen_and_wait(term: &mut Terminal, screen_path: &Path, bytes: &[u8], needle: &str) {
    use std::io::Write as _;
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(screen_path)
        .expect("open screen file");
    file.write_all(bytes).expect("append screen bytes");
    file.flush().expect("flush screen bytes");
    let handle = term.sync_handle();
    let deadline = Instant::now() + ms(4_000);
    while Instant::now() < deadline {
        let _ = term.process_events();
        if handle.contains_output_text(needle) {
            sleep(ms(15));
            let _ = term.process_events();
            return;
        }
        sleep(ms(5));
    }
    panic!("screen-driven terminal never showed expected text {needle:?}");
}

fn wait_input_outcome(sub: &SyncSubscriber, seq: u64) -> horizon_core::sync::SyncInputRecord {
    wait_until(Duration::from_secs(4), || {
        sub.input_records()
            .into_iter()
            .find(|r| r.input_seq == seq && r.outcome.is_some())
    })
}

fn send_and_assert_refused(sub: &SyncSubscriber, label: &str, payload: ClientInputPayload) {
    let seq = sub
        .enqueue_input("node-home", "pa-1", payload, DEFAULT_INPUT_TTL_MS)
        .expect("enqueue refused input");
    let rec = wait_input_outcome(sub, seq);
    assert_eq!(
        rec.outcome,
        Some(SyncInputOutcome::Refused),
        "{label} must be refused while permission prompt is open"
    );
    assert!(
        !rec.detail.is_empty(),
        "{label} refusal must carry a human-readable detail"
    );
}

fn send_and_assert_delivered_bytes(
    sub: &SyncSubscriber,
    write_log: &WriteLog,
    label: &str,
    payload: ClientInputPayload,
    expected_bytes: &[u8],
) {
    write_log.lock().expect("write log").clear();
    let seq = sub
        .enqueue_input("node-home", "pa-1", payload, DEFAULT_INPUT_TTL_MS)
        .expect("enqueue delivered input");
    let rec = wait_input_outcome(sub, seq);
    assert_eq!(
        rec.outcome,
        Some(SyncInputOutcome::Delivered),
        "{label} must be delivered"
    );
    let writes = write_log.lock().expect("write log").clone();
    assert_eq!(writes.len(), 1, "{label} must produce exactly one PTY write");
    assert_eq!(
        writes[0].1.as_slice(),
        expected_bytes,
        "{label} must deliver exact PTY bytes"
    );
}

fn assert_refused_composer_submits(sub: &SyncSubscriber, write_log: &WriteLog, single_paste: &[u8]) {
    write_log.lock().expect("write log").clear();
    send_and_assert_refused(
        sub,
        "single-chunk paste",
        ClientInputPayload::RawBytes(single_paste.to_vec()),
    );
    send_and_assert_refused(
        sub,
        "paired follow-up Enter of refused paste",
        ClientInputPayload::RawBytes(SUBMIT_ENTER_BYTES.to_vec()),
    );
    assert!(
        write_log.lock().expect("write log").is_empty(),
        "zero PTY bytes for refused single-chunk paste and paired Enter"
    );

    let mut chunk1 = BRACKETED_PASTE_START.to_vec();
    chunk1.extend_from_slice(b"chunk one ");
    let chunk2 = b"chunk two ".to_vec();
    let mut chunk3 = b"chunk three".to_vec();
    chunk3.extend_from_slice(BRACKETED_PASTE_END);
    send_and_assert_refused(sub, "chunked paste start", ClientInputPayload::RawBytes(chunk1));
    send_and_assert_refused(sub, "chunked paste middle", ClientInputPayload::RawBytes(chunk2));
    send_and_assert_refused(sub, "chunked paste end", ClientInputPayload::RawBytes(chunk3));
    send_and_assert_refused(
        sub,
        "chunked paste paired Enter",
        ClientInputPayload::RawBytes(SUBMIT_ENTER_BYTES.to_vec()),
    );
    assert!(
        write_log.lock().expect("write log").is_empty(),
        "zero PTY bytes for refused chunked paste and paired Enter"
    );

    send_and_assert_refused(
        sub,
        "prompt reply text",
        ClientInputPayload::PromptAction(SyncPromptAction {
            prompt_id: "prompt-bash-1".into(),
            decision: SyncPromptDecision::ReplyText as i32,
            reply_text: "free text reply".into(),
        }),
    );
    assert!(
        write_log.lock().expect("write log").is_empty(),
        "zero PTY bytes for refused ReplyText"
    );
}

fn assert_passing_direct_terminal_inputs(sub: &SyncSubscriber, write_log: &WriteLog) {
    let cases: [(&str, ClientInputPayload, &[u8]); 12] = [
        (
            "single digit option key",
            ClientInputPayload::RawBytes(b"2".to_vec()),
            b"2",
        ),
        ("Escape key", ClientInputPayload::RawBytes(b"\x1b".to_vec()), b"\x1b"),
        ("bare Enter alone", ClientInputPayload::RawBytes(b"\r".to_vec()), b"\r"),
        ("arrow up", ClientInputPayload::RawBytes(b"\x1b[A".to_vec()), b"\x1b[A"),
        (
            "arrow down",
            ClientInputPayload::RawBytes(b"\x1b[B".to_vec()),
            b"\x1b[B",
        ),
        (
            "arrow right",
            ClientInputPayload::RawBytes(b"\x1b[C".to_vec()),
            b"\x1b[C",
        ),
        (
            "arrow left",
            ClientInputPayload::RawBytes(b"\x1b[D".to_vec()),
            b"\x1b[D",
        ),
        ("typed char h", ClientInputPayload::RawBytes(b"h".to_vec()), b"h"),
        ("typed char e", ClientInputPayload::RawBytes(b"e".to_vec()), b"e"),
        ("typed char l", ClientInputPayload::RawBytes(b"l".to_vec()), b"l"),
        ("typed char p", ClientInputPayload::RawBytes(b"p".to_vec()), b"p"),
        (
            "explicit PromptAction::Approve",
            ClientInputPayload::PromptAction(SyncPromptAction {
                prompt_id: "prompt-bash-1".into(),
                decision: SyncPromptDecision::Approve as i32,
                reply_text: String::new(),
            }),
            b"1",
        ),
    ];
    for (label, payload, expected) in cases {
        send_and_assert_delivered_bytes(sub, write_log, label, payload, expected);
    }
}

/// The Enter directly behind one character could approve the request, so the home refuses it one time.
fn assert_enter_behind_one_character_is_refused_one_time(sub: &SyncSubscriber, write_log: &WriteLog) {
    let enter = || ClientInputPayload::RawBytes(SUBMIT_ENTER_BYTES.to_vec());
    send_and_assert_delivered_bytes(
        sub,
        write_log,
        "one character",
        ClientInputPayload::RawBytes(b"0".to_vec()),
        b"0",
    );
    let seq = sub
        .enqueue_input("node-home", "pa-1", enter(), DEFAULT_INPUT_TTL_MS)
        .expect("enqueue Enter");
    let refused = wait_input_outcome(sub, seq);
    assert_eq!(refused.outcome, Some(SyncInputOutcome::Refused));
    assert_eq!(
        refused.detail,
        "a permission prompt was open; Enter was not sent, press Enter again to send it"
    );
    assert_eq!(
        write_log.lock().expect("write log").len(),
        1,
        "zero PTY bytes for the refused Enter"
    );
    send_and_assert_delivered_bytes(sub, write_log, "second Enter", enter(), SUBMIT_ENTER_BYTES);
}

fn assert_enter_passes_after_grace_expiry(sub: &SyncSubscriber, write_log: &WriteLog, paste: Vec<u8>) {
    write_log.lock().expect("write log").clear();
    send_and_assert_refused(sub, "paste before grace expiry", ClientInputPayload::RawBytes(paste));
    assert!(write_log.lock().expect("write log").is_empty());
    sleep(ms(1_100));
    send_and_assert_delivered_bytes(
        sub,
        write_log,
        "Enter after PASTE_ENTER_GRACE expired",
        ClientInputPayload::RawBytes(SUBMIT_ENTER_BYTES.to_vec()),
        SUBMIT_ENTER_BYTES,
    );
}

fn assert_valid_paste_and_enter_delivered(sub: &SyncSubscriber, write_log: &WriteLog, body: &[u8]) {
    let mut valid_paste = BRACKETED_PASTE_START.to_vec();
    valid_paste.extend_from_slice(body);
    valid_paste.extend_from_slice(BRACKETED_PASTE_END);
    send_and_assert_delivered_bytes(
        sub,
        write_log,
        "new valid paste after prompt closes",
        ClientInputPayload::RawBytes(valid_paste.clone()),
        &valid_paste,
    );
    send_and_assert_delivered_bytes(
        sub,
        write_log,
        "new valid paste Enter after prompt closes",
        ClientInputPayload::RawBytes(SUBMIT_ENTER_BYTES.to_vec()),
        SUBMIT_ENTER_BYTES,
    );
}

#[test]
fn sync_conversation_permission_prompt_falls_back_and_refuses_only_composer_submit() {
    let dir = tempdir().expect("tempdir");
    let (mut term, screen_path) = spawn_screen_driven_terminal(dir.path());
    append_screen_and_wait(
        &mut term,
        &screen_path,
        "\r\n\u{276f} Clean the stale build directory.\r\n\u{25cf} I will remove build_dir first.\r\n".as_bytes(),
        "I will remove build_dir first.",
    );

    let hub = start_hub(&test_hub_config(dir.path().join("hub.sqlite"))).expect("hub");
    let url = format!("ws://{}/sync", hub.local_addr());
    let tok_home = issue_tok(&hub, "dev-home", SyncDeviceRole::Full, "node-home");
    let tok_away = issue_tok(&hub, "dev-away", SyncDeviceRole::Full, "");

    let mut publisher = SyncPublisher::start(fast_pub_cfg(&url, &tok_home, true)).expect("pub");
    let (mut catalog, write_log) = observed_catalog_for("pa-1", SyncPanelKind::Claude, &term);
    catalog.panels[0].active_prompt = Some(SyncActivePrompt {
        prompt_id: "prompt-bash-1".into(),
        label: "Approve agent action?".into(),
        approve_bytes: b"1".to_vec(),
        reject_bytes: b"3".to_vec(),
    });
    publisher.set_catalog(catalog.clone());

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

    let initial_doc = wait_doc(&sub, "pa-1", |d| doc_contains_text(d, "remove build_dir"));
    let epoch_before = sub
        .remote_conversation("node-home", "pa-1")
        .expect("initial snapshot")
        .stream_epoch;
    assert_ne!(epoch_before, 0);

    // 1. A real Claude permission prompt opens in the home terminal: conversation stream falls back to terminal mirror.
    append_screen_and_wait(
        &mut term,
        &screen_path,
        CLAUDE_PERMISSION_PROMPT_SCREEN.as_bytes(),
        "Esc to cancel",
    );
    publisher.notify_output();
    assert!(wait_fallback(&sub, "pa-1", SyncConversationFallbackReason::Unavailable).approval_open);

    // 2. Refused composer submits (single paste + Enter, chunked paste + Enter, ReplyText) write ZERO PTY bytes.
    let mut single_paste = BRACKETED_PASTE_START.to_vec();
    single_paste.extend_from_slice(b"rm -rf /");
    single_paste.extend_from_slice(BRACKETED_PASTE_END);
    assert_refused_composer_submits(&sub, &write_log, &single_paste);

    // 3. Direct terminal input (digits, bare Enter, Escape, arrows, typed chars) and PromptAction::Approve pass.
    //    Only the Enter directly behind one character is refused one time.
    assert_passing_direct_terminal_inputs(&sub, &write_log);
    assert_enter_behind_one_character_is_refused_one_time(&sub, &write_log);

    // 4. After PASTE_ENTER_GRACE (1 s) expires following a refused paste, a later Enter is treated as a normal Enter.
    assert_enter_passes_after_grace_expiry(&sub, &write_log, single_paste);

    // 5. When the prompt closes on the home terminal, conversation resumes on the same epoch and a new valid
    //    composer paste + Enter passes with exact PTY bytes.
    catalog.panels[0].active_prompt = None;
    publisher.set_catalog(catalog);
    append_screen_and_wait(
        &mut term,
        &screen_path,
        "\x1b[2J\x1b[H\u{276f} Clean the stale build directory.\r\n\u{25cf} Removed build_dir.\r\n".as_bytes(),
        "Removed build_dir.",
    );
    publisher.notify_output();
    let resumed_doc = wait_doc(&sub, "pa-1", |d| {
        d.revision > initial_doc.revision && doc_contains_text(d, "Removed build_dir.")
    });
    assert!(resumed_doc.permission_prompt.is_none());
    let resumed = sub.remote_conversation("node-home", "pa-1").expect("resumed snapshot");
    assert!(!resumed.approval_open);
    assert_eq!(
        resumed.stream_epoch, epoch_before,
        "resume after prompt closes keeps stream_epoch"
    );

    assert_valid_paste_and_enter_delivered(&sub, &write_log, b"next prompt");

    assert!(sub.shutdown(ms(1_500)));
    assert!(publisher.shutdown(ms(1_500)));
    assert!(term.shutdown_with_timeout(ms(1_500)));
}

#[test]
fn sync_permission_prompt_device_without_conversation_capability_matches_main_for_non_paste_input() {
    let dir = tempdir().expect("tempdir");
    let (mut term, screen_path) = spawn_screen_driven_terminal(dir.path());
    append_screen_and_wait(
        &mut term,
        &screen_path,
        CLAUDE_PERMISSION_PROMPT_SCREEN.as_bytes(),
        "Esc to cancel",
    );

    let hub = start_hub(&test_hub_config(dir.path().join("hub.sqlite"))).expect("hub");
    let url = format!("ws://{}/sync", hub.local_addr());
    let tok_home = issue_tok(&hub, "dev-home", SyncDeviceRole::Full, "node-home");
    let tok_old = issue_tok(&hub, "dev-old", SyncDeviceRole::Full, "");

    let mut publisher = SyncPublisher::start(fast_pub_cfg(&url, &tok_home, true)).expect("pub");
    let (mut catalog, write_log) = observed_catalog_for("pa-1", SyncPanelKind::Claude, &term);
    catalog.panels[0].active_prompt = Some(SyncActivePrompt {
        prompt_id: "prompt-bash-1".into(),
        label: "Approve agent action?".into(),
        approve_bytes: b"1".to_vec(),
        reject_bytes: b"3".to_vec(),
    });
    publisher.set_catalog(catalog);

    // Away device WITHOUT conversation capability (`enable_conversation_sync = false`).
    let mut old_sub = SyncSubscriber::start(fast_sub_cfg(
        &url,
        &tok_old,
        dir.path().join("old.sqlite"),
        "dev-old",
        SyncDeviceRole::Full,
        false,
    ))
    .expect("old sub");
    wait_board_panel(&old_sub, "pa-1");
    old_sub.set_visible_panels(vec![panel_ref("pa-1")]);
    wait_until(Duration::from_secs(4), || {
        let m = old_sub.panel_mirror("node-home", "pa-1")?;
        m.screen()
            .into_iter()
            .flat_map(|s| &s.lines)
            .any(|l| l.contains("Do you want to proceed?"))
            .then_some(())
    });

    // Each key arrives unchanged while the permission prompt is open. Allow and Deny get their key from the live
    // screen, so the stored refusal byte does not reach the agent.
    let cases: [(&str, ClientInputPayload, &[u8]); 11] = [
        ("option digit 1", ClientInputPayload::RawBytes(b"1".to_vec()), b"1"),
        ("option digit 3", ClientInputPayload::RawBytes(b"3".to_vec()), b"3"),
        ("non-option digit", ClientInputPayload::RawBytes(b"9".to_vec()), b"9"),
        ("Escape", ClientInputPayload::RawBytes(b"\x1b".to_vec()), b"\x1b"),
        ("bare CR", ClientInputPayload::RawBytes(b"\r".to_vec()), b"\r"),
        ("bare LF", ClientInputPayload::RawBytes(b"\n".to_vec()), b"\n"),
        ("arrow up", ClientInputPayload::RawBytes(b"\x1b[A".to_vec()), b"\x1b[A"),
        (
            "arrow down",
            ClientInputPayload::RawBytes(b"\x1b[B".to_vec()),
            b"\x1b[B",
        ),
        ("typed char y", ClientInputPayload::RawBytes(b"y".to_vec()), b"y"),
        (
            "PromptAction::Approve",
            ClientInputPayload::PromptAction(SyncPromptAction {
                prompt_id: "prompt-bash-1".into(),
                decision: SyncPromptDecision::Approve as i32,
                reply_text: String::new(),
            }),
            b"1",
        ),
        (
            "PromptAction::Reject",
            ClientInputPayload::PromptAction(SyncPromptAction {
                prompt_id: "prompt-bash-1".into(),
                decision: SyncPromptDecision::Reject as i32,
                reply_text: String::new(),
            }),
            b"\x1b",
        ),
    ];

    for (label, payload, expected) in cases {
        send_and_assert_delivered_bytes(&old_sub, &write_log, label, payload, expected);
    }
    // The Enter directly behind one character is the exception (SYNC-172).
    assert_enter_behind_one_character_is_refused_one_time(&old_sub, &write_log);

    assert!(old_sub.shutdown(ms(1_500)));
    assert!(publisher.shutdown(ms(1_500)));
    assert!(term.shutdown_with_timeout(ms(1_500)));
}

#[test]
fn sync_conversation_deferred_subscribe_while_permission_prompt_open_emits_unavailable() {
    let dir = tempdir().expect("tempdir");
    let (mut term, screen_path) = spawn_screen_driven_terminal(dir.path());
    append_screen_and_wait(
        &mut term,
        &screen_path,
        "\r\n\u{276f} Clean the stale build directory.\r\n\u{25cf} I will remove build_dir first.\r\n".as_bytes(),
        "I will remove build_dir first.",
    );

    let hub = start_hub(&test_hub_config(dir.path().join("hub.sqlite"))).expect("start hub");
    let url = format!("ws://{}/sync", hub.local_addr());
    let tok_home = issue_tok(&hub, "dev-home", SyncDeviceRole::Full, "node-home");
    let tok_away = issue_tok(&hub, "dev-away", SyncDeviceRole::Full, "");

    let mut pub1 = SyncPublisher::start(fast_pub_cfg(&url, &tok_home, true)).expect("pub1");
    pub1.set_catalog(catalog_for(vec![("p-defer-perm", SyncPanelKind::Claude, &term)]));

    let mut sub = SyncSubscriber::start(fast_sub_cfg(
        &url,
        &tok_away,
        dir.path().join("away.sqlite"),
        "dev-away",
        SyncDeviceRole::Full,
        true,
    ))
    .expect("sub");
    wait_board_panel(&sub, "p-defer-perm");
    sub.set_conversation_subscriptions(vec![panel_ref("p-defer-perm")]);

    let initial_doc = wait_doc(&sub, "p-defer-perm", |d| doc_contains_text(d, "remove build_dir"));
    let epoch_before = sub
        .remote_conversation("node-home", "p-defer-perm")
        .expect("initial snapshot")
        .stream_epoch;
    assert_ne!(epoch_before, 0);
    assert!(initial_doc.permission_prompt.is_none());

    // Restart home while a permission prompt is ALREADY open on the panel before
    // the restarted home publishes its first catalog.
    assert!(pub1.shutdown(ms(1_500)));
    append_screen_and_wait(
        &mut term,
        &screen_path,
        CLAUDE_PERMISSION_PROMPT_SCREEN.as_bytes(),
        "Esc to cancel",
    );

    let mut pub2 = SyncPublisher::start(fast_pub_cfg(&url, &tok_home, true)).expect("pub2");
    wait_until(ms(3_000), || pub2.is_online().then_some(()));
    sleep(ms(150));

    // Replayed subscribe must be held, not rejected with premature PanelClosed.
    let snap_while_loading = sub.remote_conversation("node-home", "p-defer-perm").expect("snap");
    assert_ne!(
        snap_while_loading.status,
        RemoteConversationStatus::Fallback(SyncConversationFallbackReason::PanelClosed),
        "replayed subscribe before first catalog must not emit premature PanelClosed"
    );

    // First catalog arrives while the permission prompt is already open: the flushed
    // subscribe must emit Unavailable fallback (never a document refused by the wire guard).
    pub2.set_catalog(catalog_for(vec![("p-defer-perm", SyncPanelKind::Claude, &term)]));
    assert!(wait_fallback(&sub, "p-defer-perm", SyncConversationFallbackReason::Unavailable).approval_open);

    // Once the permission prompt closes, the stream recovers cleanly with a full document
    // on the restarted home's new stream_epoch.
    append_screen_and_wait(
        &mut term,
        &screen_path,
        "\x1b[2J\x1b[H\u{276f} Clean the stale build directory.\r\n\u{25cf} Removed build_dir.\r\n".as_bytes(),
        "Removed build_dir.",
    );
    pub2.notify_output();
    let resumed_doc = wait_doc(&sub, "p-defer-perm", |d| doc_contains_text(d, "Removed build_dir."));
    assert!(resumed_doc.permission_prompt.is_none());
    let resumed = sub
        .remote_conversation("node-home", "p-defer-perm")
        .expect("resumed snapshot");
    assert!(!resumed.approval_open);
    assert_ne!(resumed.stream_epoch, 0);
    assert_ne!(resumed.stream_epoch, epoch_before);

    assert!(sub.shutdown(ms(1_500)));
    assert!(pub2.shutdown(ms(1_500)));
    assert!(term.shutdown_with_timeout(ms(1_500)));
}

fn claude_prompt_suggestion_screen(suggestion: Option<&str>) -> Vec<u8> {
    let mut out = String::from(
        "\x1b[2J\x1b[H\x1b[?2004h\
        \u{276f} Summarize the morning harbour checks.\r\n\
        \r\n\
        \u{25cf} All three morning harbour checks are recorded.\r\n\
        \r\n\
        \x1b[38;2;136;136;136m\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\x1b[0m\r\n",
    );
    if let Some(text) = suggestion {
        let mut chars = text.chars();
        let first = chars.next().expect("non-empty suggestion");
        let rest: String = chars.collect();
        let _ = write!(
            out,
            "\x1b[38;2;153;153;153m\u{276f}\u{00a0}\x1b[39;7m{first}\x1b[27;2m{rest}\x1b[0m\r\n"
        );
    } else {
        out.push_str("\x1b[38;2;153;153;153m\u{276f}\u{00a0}\x1b[0m\r\n");
    }
    out.push_str(
        "\x1b[38;2;136;136;136m\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\x1b[0m\r\n\
        \x1b[39m  ? for shortcuts\r\n",
    );
    out.into_bytes()
}

#[test]
fn sync_conversation_prompt_suggestion_full_delta_change_clear_and_fallback() {
    let dir = tempdir().expect("tempdir");
    let (mut term, screen_path) = spawn_screen_driven_terminal(dir.path());
    append_screen_and_wait(
        &mut term,
        &screen_path,
        &claude_prompt_suggestion_screen(Some("Check the afternoon tide log")),
        "afternoon tide log",
    );

    let hub = start_hub(&test_hub_config(dir.path().join("hub.sqlite"))).expect("start hub");
    let url = format!("ws://{}/sync", hub.local_addr());
    let tok_home = issue_tok(&hub, "dev-home", SyncDeviceRole::Full, "node-home");
    let tok_away = issue_tok(&hub, "dev-away", SyncDeviceRole::Full, "");

    let mut publisher = SyncPublisher::start(fast_pub_cfg(&url, &tok_home, true)).expect("pub");
    publisher.set_catalog(catalog_for(vec![("p-sugg", SyncPanelKind::Claude, &term)]));

    let mut sub = SyncSubscriber::start(fast_sub_cfg(
        &url,
        &tok_away,
        dir.path().join("away.sqlite"),
        "dev-away",
        SyncDeviceRole::Full,
        true,
    ))
    .expect("sub");
    wait_board_panel(&sub, "p-sugg");
    sub.set_conversation_subscriptions(vec![panel_ref("p-sugg")]);

    let initial = wait_until(ms(5_000), || {
        let snap = sub.remote_conversation("node-home", "p-sugg")?;
        (snap.prompt_suggestion.as_deref() == Some("Check the afternoon tide log")).then_some(snap)
    });
    let initial_epoch = initial.stream_epoch;
    let initial_rev = match initial.status {
        RemoteConversationStatus::Document(ref doc) => doc.revision,
        _ => panic!("expected Document"),
    };
    assert_ne!(initial_epoch, 0);

    // Changing only the prompt suggestion publishes a delta with higher revision in the same epoch.
    append_screen_and_wait(
        &mut term,
        &screen_path,
        &claude_prompt_suggestion_screen(Some("Inspect the north pier")),
        "Inspect the north pier",
    );
    publisher.notify_output();
    let updated = wait_until(ms(5_000), || {
        let snap = sub.remote_conversation("node-home", "p-sugg")?;
        (snap.prompt_suggestion.as_deref() == Some("Inspect the north pier")).then_some(snap)
    });
    assert_eq!(updated.stream_epoch, initial_epoch);
    let updated_rev = match updated.status {
        RemoteConversationStatus::Document(ref doc) => doc.revision,
        _ => panic!("expected Document"),
    };
    assert!(updated_rev > initial_rev);

    // Clearing the prompt suggestion sends "" and clears it on the away subscriber.
    append_screen_and_wait(
        &mut term,
        &screen_path,
        &claude_prompt_suggestion_screen(None),
        "? for shortcuts",
    );
    publisher.notify_output();
    let cleared = wait_until(ms(5_000), || {
        let snap = sub.remote_conversation("node-home", "p-sugg")?;
        let RemoteConversationStatus::Document(ref doc) = snap.status else {
            return None;
        };
        (doc.revision > updated_rev && snap.prompt_suggestion.is_none()).then_some(snap)
    });
    assert_eq!(cleared.stream_epoch, initial_epoch);

    // Setting again, entering alt screen clears it on fallback, leaving restores it.
    append_screen_and_wait(
        &mut term,
        &screen_path,
        &claude_prompt_suggestion_screen(Some("Log the evening sounding")),
        "evening sounding",
    );
    publisher.notify_output();
    let _ = wait_until(ms(5_000), || {
        let snap = sub.remote_conversation("node-home", "p-sugg")?;
        (snap.prompt_suggestion.as_deref() == Some("Log the evening sounding")).then_some(snap)
    });

    append_screen_and_wait(&mut term, &screen_path, b"\x1b[?1049hALT_SCREEN\r\n", "ALT_SCREEN");
    publisher.notify_output();
    let fallback_snap = wait_fallback(&sub, "p-sugg", SyncConversationFallbackReason::AlternateScreen);
    assert_eq!(fallback_snap.prompt_suggestion, None);

    append_screen_and_wait(&mut term, &screen_path, b"\x1b[?1049l", "evening sounding");
    publisher.notify_output();
    let after_alt = wait_until(ms(5_000), || {
        let snap = sub.remote_conversation("node-home", "p-sugg")?;
        (snap.prompt_suggestion.as_deref() == Some("Log the evening sounding")).then_some(snap)
    });
    assert!(matches!(after_alt.status, RemoteConversationStatus::Document(_)));

    assert!(sub.shutdown(ms(1_500)));
    assert!(publisher.shutdown(ms(1_500)));
    assert!(term.shutdown_with_timeout(ms(1_500)));
}
