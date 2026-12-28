use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_conversation::{BlockId, LaneMark, LaneState, LaneStep, LaneSummary, WhyAsk, WhySummary};
use horizon_core::agent_work::{
    AgentContextUse, AgentModelInUse, HelperState, PullRequestSource, RepositoryName, SessionHelper, SessionHelpers,
    SessionPullRequests, TokenTotals, TurnLedger, TurnState,
};
use horizon_core::stories::{
    LIVE_PANELS_INTERVAL, SESSION_WORK_TOKEN_INTERVAL, StoryFeedState, StoryRecorder, StoryState, StoryStore,
};
use horizon_core::{BackgroundWork, PanelKind, PanelOptions, SyncMode};
use horizon_sync_protocol::StoryState as ProtoStoryState;

use crate::app::test_support::test_app;

fn sample_summary(ask: &str, slug: &str, title: &str, state: LaneState) -> Arc<WhySummary> {
    Arc::new(WhySummary {
        asks: vec![WhyAsk {
            block: BlockId(1),
            text: ask.to_owned(),
            answers: None,
        }],
        asked: None,
        lane: Some(LaneSummary {
            slug: slug.to_owned(),
            state,
            title: Some(title.to_owned()),
            steps: vec![LaneStep {
                text: "Ship".to_owned(),
                mark: Some(LaneMark::Working),
                note: None,
            }],
            next: Some("Run checks".to_owned()),
            waits: None,
            block: BlockId(2),
            fresh: true,
        }),
    })
}

fn ask_only_summary(ask: &str) -> Arc<WhySummary> {
    Arc::new(WhySummary {
        asks: vec![WhyAsk {
            block: BlockId(1),
            text: ask.to_owned(),
            answers: None,
        }],
        asked: None,
        lane: None,
    })
}

#[test]
fn away_device_records_nothing_and_creates_no_stories_file() {
    let (_temp, mut app) = test_app();
    app.template_config.sync.mode = SyncMode::Away;
    let ws = app.board.create_workspace("Work");
    let pid = app
        .board
        .create_panel(
            PanelOptions {
                name: Some("Agent".to_owned()),
                kind: PanelKind::Claude,
                command: Some("/bin/true".to_owned()),
                ..PanelOptions::default()
            },
            ws,
        )
        .expect("create panel");
    let local_id = app.board.panel(pid).expect("panel").local_id.clone();

    app.sync.published.agent_why.observe_for_test(
        &local_id,
        Some(sample_summary(
            "Fix example/board",
            "board-fix",
            "Fix board",
            LaneState::Working,
        )),
    );
    app.record_stories_from_board();
    assert!(!app.is_stories_home());
    assert!(!app.stories.is_worker_started());
    assert!(app.stories.shutdown());
    assert!(
        !app.session_store.home().stories_path().exists(),
        "away device must never create stories.sqlite"
    );
}

#[test]
fn desktop_home_records_story_session_end_and_survives_panel_close() {
    let (_temp, mut app) = test_app();
    app.template_config.sync.mode = SyncMode::Home;
    let ws = app.board.create_workspace("Work");
    let pid = app
        .board
        .create_panel(
            PanelOptions {
                name: Some("Agent".to_owned()),
                kind: PanelKind::Claude,
                command: Some("/bin/true".to_owned()),
                ..PanelOptions::default()
            },
            ws,
        )
        .expect("create panel");
    let local_id = app.board.panel(pid).expect("panel").local_id.clone();

    let mut ledger = TurnLedger::default();
    ledger.session_id = "sess-home-1".to_owned();
    ledger.updated_at_millis = 1_000;
    let ctx = egui::Context::default();
    app.apply_attention_values(vec![(pid, local_id.clone(), Some(ledger))], &ctx);
    app.sync.published.agent_why.observe_for_test(
        &local_id,
        Some(sample_summary(
            "Add story store",
            "stories",
            "Story store",
            LaneState::Working,
        )),
    );
    app.record_stories_from_board();

    // Mark lane done, then close the panel and shut down the recorder.
    app.sync.published.agent_why.observe_for_test(
        &local_id,
        Some(sample_summary(
            "Add story store",
            "stories",
            "Story store",
            LaneState::Done,
        )),
    );
    app.record_stories_from_board();
    app.board.close_panel(pid);
    app.record_stories_from_board();
    assert!(app.stories.shutdown());

    let reopened = StoryStore::open(&app.session_store.home().stories_path()).expect("open stories");
    let stories = reopened.recent(10).expect("recent");
    assert_eq!(stories.len(), 1);
    assert_eq!(stories[0].slug.as_deref(), Some("stories"));
    assert_eq!(stories[0].title, "Story store");
    assert_eq!(stories[0].state, StoryState::Done);
    assert_eq!(stories[0].sessions.len(), 1);
    assert_eq!(stories[0].sessions[0].agent, "claude");
    assert_eq!(stories[0].sessions[0].session_id, "sess-home-1");
    assert!(
        stories[0].sessions[0].ended_ms.is_some(),
        "closing the panel must mark its session row ended"
    );
}

#[test]
fn desktop_home_waits_for_session_id_and_avoids_duplicate_slugless_story() {
    let (_temp, mut app) = test_app();
    app.template_config.sync.mode = SyncMode::Home;
    let ws = app.board.create_workspace("Work");
    let pid = app
        .board
        .create_panel(
            PanelOptions {
                name: Some("Agent".to_owned()),
                kind: PanelKind::Codex,
                command: Some("/bin/sh".to_owned()),
                ..PanelOptions::default()
            },
            ws,
        )
        .expect("create panel");
    let panel = app.board.panel(pid).expect("panel");
    assert!(
        panel.session_binding.is_none(),
        "codex starts without a session binding"
    );
    let local_id = panel.local_id.clone();

    // Before the ledger or binding provides a session ID, an ask without a lane
    // must record nothing and must not start the stories worker.
    app.sync
        .published
        .agent_why
        .observe_for_test(&local_id, Some(ask_only_summary("Fix example/board")));
    app.record_stories_from_board();
    assert!(!app.stories.is_worker_started());
    assert!(!app.session_store.home().stories_path().exists());

    // Once the session ID arrives, exactly one story is recorded.
    let mut ledger = TurnLedger::default();
    ledger.session_id = "sess-delayed-1".to_owned();
    ledger.updated_at_millis = 1_500;
    let ctx = egui::Context::default();
    app.apply_attention_values(vec![(pid, local_id.clone(), Some(ledger))], &ctx);
    app.record_stories_from_board();
    assert!(app.stories.shutdown());

    let reopened = StoryStore::open(&app.session_store.home().stories_path()).expect("open stories");
    let stories = reopened.recent(10).expect("recent");
    assert_eq!(stories.len(), 1, "delayed session id must produce one story");
    assert_eq!(stories[0].words, "Fix example/board");
    assert_eq!(stories[0].sessions.len(), 1);
    assert_eq!(stories[0].sessions[0].session_id, "sess-delayed-1");
}

#[test]
fn non_home_desktop_does_not_run_home_why_pass_or_start_conversation_read() {
    let cases = [
        ("sync off, disabled", SyncMode::Off, false),
        ("sync off, enabled", SyncMode::Off, true),
        ("away mode, enabled", SyncMode::Away, true),
        ("home mode, disabled", SyncMode::Home, false),
    ];

    for (label, mode, enabled) in cases {
        let (_temp, mut app) = test_app();
        app.template_config.sync.mode = mode;
        app.template_config.sync.enabled = enabled;
        let ws = app.board.create_workspace("Work");
        let pid = app
            .board
            .create_panel(
                PanelOptions {
                    name: Some("Agent".to_owned()),
                    kind: PanelKind::Claude,
                    command: Some("/bin/sh".to_owned()),
                    ..PanelOptions::default()
                },
                ws,
            )
            .expect("create panel");
        let local_id = app.board.panel(pid).expect("panel").local_id.clone();

        // Confirm the panel would be eligible for a conversation read if the home pass ran.
        let panel = app.board.panel(pid).expect("panel");
        assert!(panel.visible && !panel.transient, "{label}");
        assert!(panel.kind.conversation_agent_kind().is_some(), "{label}");
        assert!(!panel.child_exited(), "{label}");
        assert!(!panel.conversation_is_settled(), "{label}");

        let ctx = egui::Context::default();
        assert_eq!(
            app.poll_home_mode(&ctx, true),
            None,
            "{label}: poll_home_mode must return early"
        );
        assert!(
            !app.poll_sync(&ctx, true),
            "{label}: poll_sync must not run home why pass"
        );
        assert!(!app.is_stories_home(), "{label}");
        assert!(
            !app.sync.published.agent_why.has_run_pass(),
            "{label}: agent_why pass must not run on non-home desktop"
        );
        assert!(
            !app.sync.published.agent_why.has_requested(&local_id),
            "{label}: no agent_why read may be requested"
        );
        assert!(
            !app.conversation_worker.is_running(),
            "{label}: non-home desktop must start no conversation read"
        );
        assert!(!app.stories.is_worker_started(), "{label}");
        assert!(
            !app.session_store.home().stories_path().exists(),
            "{label}: non-home desktop must create no stories.sqlite"
        );
    }
}

#[test]
fn replacing_the_board_ends_the_live_sessions_of_its_panels() {
    let (_temp, mut app) = test_app();
    app.template_config.sync.mode = SyncMode::Home;
    let ws = app.board.create_workspace("Work");
    let pid = app
        .board
        .create_panel(
            PanelOptions {
                name: Some("Agent".to_owned()),
                kind: PanelKind::Claude,
                command: Some("/bin/sh".to_owned()),
                ..PanelOptions::default()
            },
            ws,
        )
        .expect("create panel");
    let local_id = app.board.panel(pid).expect("panel").local_id.clone();
    let mut ledger = TurnLedger::default();
    ledger.session_id = "sess-replaced-1".to_owned();
    ledger.updated_at_millis = 1_000;
    let ctx = egui::Context::default();
    app.apply_attention_values(vec![(pid, local_id.clone(), Some(ledger))], &ctx);
    app.sync
        .published
        .agent_why
        .observe_for_test(&local_id, Some(ask_only_summary("Fix example/board")));
    app.record_stories_from_board();

    app.stories.reset_board();
    assert!(app.stories.shutdown());

    // Read the row directly: a new open of the store ends every live row with
    // `ended_ms = last_ms`, which would hide a missing end.
    let path = app.session_store.home().stories_path();
    let conn = rusqlite::Connection::open(path).expect("open database");
    let ended_ms: Option<i64> = conn
        .query_row("SELECT ended_ms FROM story_sessions", [], |row| row.get(0))
        .expect("one session row");
    assert!(ended_ms.is_some(), "the replaced board must end its sessions");
}

#[test]
fn a_replaced_session_ends_one_time_before_the_first_ask_of_the_next_session() {
    let (temp, mut app) = test_app();
    app.template_config.sync.mode = SyncMode::Home;
    let ws = app.board.create_workspace("Work");
    let pid = app
        .board
        .create_panel(
            PanelOptions {
                name: Some("Agent".to_owned()),
                kind: PanelKind::Claude,
                command: Some("/bin/sh".to_owned()),
                ..PanelOptions::default()
            },
            ws,
        )
        .expect("create panel");
    let local_id = app.board.panel(pid).expect("panel").local_id.clone();
    let ctx = egui::Context::default();
    let ledger = |session: &str, updated_at_millis: i64| {
        let mut ledger = TurnLedger::default();
        ledger.session_id = session.to_owned();
        ledger.updated_at_millis = updated_at_millis;
        Some(ledger)
    };
    app.apply_attention_values(vec![(pid, local_id.clone(), ledger("sess-first", 1_000))], &ctx);
    app.sync
        .published
        .agent_why
        .observe_for_test(&local_id, Some(ask_only_summary("Fix example/board")));
    app.record_stories_from_board();

    // The next session has no ask yet, so its fingerprint is zero.
    app.sync.published.agent_why.observe_for_test(&local_id, None);
    assert_eq!(app.sync.published.agent_why.fingerprint(&local_id), 0);
    app.apply_attention_values(vec![(pid, local_id.clone(), ledger("sess-next", 2_000))], &ctx);
    app.record_stories_from_board();
    assert!(app.stories.shutdown());
    let path = app.session_store.home().stories_path();
    let live_sessions = |path: &std::path::Path| -> i64 {
        rusqlite::Connection::open(path)
            .expect("open database")
            .query_row(
                "SELECT COUNT(*) FROM story_sessions WHERE ended_ms IS NULL",
                [],
                |row| row.get(0),
            )
            .expect("count live sessions")
    };
    assert_eq!(live_sessions(&path), 0, "the replaced session must end");

    // A recorder starts its worker with the first event. An idle worker shows
    // that the later passes send nothing.
    let quiet_path = temp.path().join("quiet.sqlite");
    app.stories.recorder = StoryRecorder::new(quiet_path, BackgroundWork::new());
    app.record_stories_from_board();
    app.record_story_for_panel(&local_id);
    app.record_stories_from_board();
    assert!(!app.stories.is_worker_started(), "the end must go out one time");

    // The first session comes back without a new ask and opens its row again.
    app.stories.recorder = StoryRecorder::new(path.clone(), BackgroundWork::new());
    app.apply_attention_values(vec![(pid, local_id.clone(), ledger("sess-first", 3_000))], &ctx);
    app.sync
        .published
        .agent_why
        .observe_for_test(&local_id, Some(ask_only_summary("Fix example/board")));
    app.record_stories_from_board();
    assert!(app.stories.shutdown());
    assert_eq!(live_sessions(&path), 1, "the first session must be live again");
}

fn join_step_summary(mark: LaneMark) -> Arc<WhySummary> {
    Arc::new(WhySummary {
        asks: vec![WhyAsk {
            block: BlockId(1),
            text: "Ship join".to_owned(),
            answers: None,
        }],
        asked: None,
        lane: Some(LaneSummary {
            slug: "join-slug".to_owned(),
            state: LaneState::Working,
            title: Some("Ship join".to_owned()),
            steps: vec![LaneStep {
                text: "Wire pieces".to_owned(),
                mark: Some(mark),
                note: None,
            }],
            next: None,
            waits: None,
            block: BlockId(2),
            fresh: true,
        }),
    })
}

fn sample_work_helpers() -> SessionHelpers {
    SessionHelpers {
        rows: vec![SessionHelper {
            id: "h-1".to_owned(),
            name: "helper".to_owned(),
            kind: "subagent".to_owned(),
            model: None,
            state: HelperState::Running,
            started_at_ms: Some(1_000),
            last_activity_ms: 1_000,
            tokens: Some(TokenTotals {
                input: 100,
                cache_write: 50,
                cache_read: 400,
                output: 50,
            }),
        }],
        ended_count: 1,
        ended_tokens: TokenTotals {
            input: 200,
            cache_write: 0,
            cache_read: 100,
            output: 100,
        },
        complete: true,
    }
}

fn seed_session_work_panel() -> (tempfile::TempDir, crate::app::HorizonApp, String, SessionPullRequests) {
    let (temp, mut app) = test_app();
    app.template_config.sync.mode = SyncMode::Home;
    let ws = app.board.create_workspace("Work");
    let pid = app
        .board
        .create_panel(
            PanelOptions {
                name: Some("Agent".to_owned()),
                kind: PanelKind::Claude,
                command: Some("/bin/sh".to_owned()),
                ..PanelOptions::default()
            },
            ws,
        )
        .expect("create panel");
    let local_id = app.board.panel(pid).expect("panel").local_id.clone();

    let mut ledger = TurnLedger::default();
    ledger.session_id = "sess-work-1".to_owned();
    ledger.updated_at_millis = 1_000;
    let ctx = egui::Context::default();
    app.apply_attention_values(vec![(pid, local_id.clone(), Some(ledger))], &ctx);
    app.sync
        .published
        .agent_why
        .observe_for_test(&local_id, Some(join_step_summary(LaneMark::Working)));
    app.attention.set_session_tokens_for_test(
        &local_id,
        Some(TokenTotals {
            input: 1_000,
            cache_write: 200,
            cache_read: 5_000,
            output: 300,
        }),
        true,
    );
    app.attention.set_helpers_for_test(&local_id, &sample_work_helpers());
    let mut prs = SessionPullRequests::default();
    prs.record(
        RepositoryName::parse("example/board"),
        88,
        Some("feat/join"),
        Some(10_000),
        PullRequestSource::Opened,
    );
    app.attention.set_pull_requests_for_test(&local_id, prs.clone());
    (temp, app, local_id, prs)
}

#[test]
fn session_work_sends_after_panel_observed_with_helpers_and_throttles_token_only_changes() {
    let (temp, mut app, local_id, mut prs) = seed_session_work_panel();

    let t0 = Instant::now();
    app.record_stories_from_board_at(10_000, t0);

    app.attention.set_session_tokens_for_test(
        &local_id,
        Some(TokenTotals {
            input: 1_500,
            cache_write: 200,
            cache_read: 5_000,
            output: 400,
        }),
        true,
    );
    app.record_stories_from_board_at(70_000, t0 + SESSION_WORK_TOKEN_INTERVAL);

    app.attention.set_session_tokens_for_test(
        &local_id,
        Some(TokenTotals {
            input: 2_000,
            cache_write: 200,
            cache_read: 5_000,
            output: 500,
        }),
        true,
    );
    app.sync
        .published
        .agent_why
        .observe_for_test(&local_id, Some(join_step_summary(LaneMark::Done)));
    app.record_stories_from_board_at(75_000, t0 + SESSION_WORK_TOKEN_INTERVAL + Duration::from_secs(5));

    prs.record(
        RepositoryName::parse("example/board"),
        89,
        Some("feat/second"),
        Some(76_000),
        PullRequestSource::Opened,
    );
    app.attention.set_pull_requests_for_test(&local_id, prs);
    let last_send_ms = 76_000;
    let last_send_instant = t0 + SESSION_WORK_TOKEN_INTERVAL + Duration::from_secs(6);
    app.record_stories_from_board_at(last_send_ms, last_send_instant);
    assert!(app.stories.shutdown());

    let path = app.session_store.home().stories_path();
    let store = StoryStore::open(&path).expect("open stories");
    let stories = store.recent(10).expect("recent");
    assert_eq!(stories.len(), 1);
    assert_eq!(stories[0].pull_requests.len(), 2);
    assert_eq!(stories[0].pull_requests[0].number, 88);
    assert_eq!(stories[0].pull_requests[0].step_key.as_deref(), Some("wire pieces"));
    assert_eq!(stories[0].pull_requests[1].number, 89);
    assert_eq!(
        stories[0].tokens.map(|t| (t.totals.total(), t.complete)),
        Some((8_700, true))
    );
    assert_eq!(stories[0].pieces.len(), 1);
    assert_eq!(stories[0].pieces[0].tokens.map(TokenTotals::total), Some(1_200));

    let quiet_path = temp.path().join("quiet-unchanged.sqlite");
    app.stories.recorder = StoryRecorder::new(quiet_path, BackgroundWork::new());
    app.record_stories_from_board_at(last_send_ms + 5_000, last_send_instant + Duration::from_secs(5));
    app.record_stories_from_board_at(
        last_send_ms + 120_000,
        last_send_instant + SESSION_WORK_TOKEN_INTERVAL * 2,
    );
    assert!(!app.stories.is_worker_started(), "unchanged board must send nothing");

    app.attention.set_session_tokens_for_test(
        &local_id,
        Some(TokenTotals {
            input: 2_500,
            cache_write: 200,
            cache_read: 5_000,
            output: 600,
        }),
        true,
    );
    app.record_stories_from_board_at(last_send_ms + 59_999, last_send_instant + Duration::from_millis(59_999));
    assert!(
        !app.stories.is_worker_started(),
        "tokens-only change under 60s must be throttled"
    );

    app.record_stories_from_board_at(last_send_ms + 60_000, last_send_instant + SESSION_WORK_TOKEN_INTERVAL);
    assert!(app.stories.is_worker_started(), "tokens-only change must send at 60s");
    assert!(app.stories.shutdown());
}

fn seed_live_panels_board() -> (tempfile::TempDir, crate::app::HorizonApp, String, String) {
    let (temp, mut app) = test_app();
    app.template_config.sync.mode = SyncMode::Home;
    let ws = app.board.create_workspace("Work");
    let pid_story = app
        .board
        .create_panel(
            PanelOptions {
                name: Some("Story Agent".to_owned()),
                kind: PanelKind::Claude,
                command: Some("sleep".to_owned()),
                args: vec!["30".to_owned()],
                ..PanelOptions::default()
            },
            ws,
        )
        .expect("create story panel");
    let pid_loose = app
        .board
        .create_panel(
            PanelOptions {
                name: Some("Loose Agent".to_owned()),
                kind: PanelKind::Codex,
                command: Some("sleep".to_owned()),
                args: vec!["30".to_owned()],
                ..PanelOptions::default()
            },
            ws,
        )
        .expect("create loose panel");
    let local_story = app.board.panel(pid_story).expect("panel").local_id.clone();
    let local_loose = app.board.panel(pid_loose).expect("panel").local_id.clone();

    let mut ledger = TurnLedger::default();
    ledger.session_id = "sess-live-1".to_owned();
    ledger.prompt_id = Some("prompt-1".to_owned());
    ledger.state = TurnState::Blocked;
    ledger.updated_at_millis = horizon_core::current_unix_millis();
    let ctx = egui::Context::default();
    app.apply_attention_values(vec![(pid_story, local_story.clone(), Some(ledger))], &ctx);
    assert_eq!(app.panel_attention(&local_story), horizon_core::Attention::NeedsYou);
    app.sync.published.agent_why.observe_for_test(
        &local_story,
        Some(sample_summary(
            "Ship live facts",
            "live-facts",
            "Live facts",
            LaneState::Working,
        )),
    );
    app.attention.set_context_use_for_test(
        &local_story,
        AgentContextUse {
            context_tokens: 55_000,
            cache_expires_at_ms: None,
        },
    );
    app.attention.set_model_in_use_for_test(
        &local_story,
        AgentModelInUse {
            model: "claude-sonnet-4-6".to_owned(),
            effort: "high".to_owned(),
        },
    );
    app.attention.set_helpers_for_test(&local_story, &sample_work_helpers());
    (temp, app, local_story, local_loose)
}

#[test]
fn live_panels_sends_zero_on_unchanged_board_throttles_to_one_second_and_populates_feed() {
    let (_temp, mut app, local_story, local_loose) = seed_live_panels_board();

    let feed = app.story_feed();
    let reader = feed.open_reader();
    let t0 = Instant::now();
    app.record_stories_from_board_at(10_000, t0);
    assert_eq!(app.stories.live_panels_send_count(), 1);

    app.record_stories_from_board_at(12_000, t0 + Duration::from_secs(2));
    app.record_stories_from_board_at(15_000, t0 + Duration::from_secs(5));
    assert_eq!(
        app.stories.live_panels_send_count(),
        1,
        "unchanged board must send zero LivePanels updates"
    );

    let t_change_base = t0 + Duration::from_secs(5);
    app.attention.set_context_use_for_test(
        &local_story,
        AgentContextUse {
            context_tokens: 61_000,
            cache_expires_at_ms: None,
        },
    );
    app.record_stories_from_board_at(15_200, t_change_base);
    assert_eq!(app.stories.live_panels_send_count(), 2);

    app.attention.set_context_use_for_test(
        &local_story,
        AgentContextUse {
            context_tokens: 62_000,
            cache_expires_at_ms: None,
        },
    );
    app.record_stories_from_board_at(15_500, t_change_base + Duration::from_millis(500));
    assert_eq!(
        app.stories.live_panels_send_count(),
        2,
        "LivePanels must be throttled to at most once per second across all panels"
    );

    app.record_stories_from_board_at(16_300, t_change_base + LIVE_PANELS_INTERVAL);
    assert_eq!(app.stories.live_panels_send_count(), 3);

    let deadline = Instant::now() + Duration::from_secs(5);
    while app.stories.work.in_flight() > 0 || !matches!(reader.state(), StoryFeedState::Ready(_)) {
        assert!(Instant::now() < deadline, "worker did not finish queued events");
        std::thread::yield_now();
    }
    app.stories.work.force_gates_due();
    reader.request_snapshot();
    assert!(app.stories.shutdown());

    let StoryFeedState::Ready(snap) = reader.state() else {
        panic!("expected Ready snapshot in feed");
    };
    assert_eq!(snap.rows.len(), 1);
    assert_eq!(snap.rows[0].title, "Live facts");
    assert_eq!(
        snap.rows[0].state(),
        ProtoStoryState::NeedsYou,
        "board NeedsYou attention must override working lane"
    );
    assert_eq!(snap.rows[0].agents.len(), 1);
    assert_eq!(snap.rows[0].agents[0].panel_id, local_story);
    assert_eq!(snap.rows[0].agents[0].model, "claude-sonnet-4-6");
    assert_eq!(snap.rows[0].agents[0].effort, "high");
    assert_eq!(snap.rows[0].agents[0].context_tokens, 62_000);
    assert_eq!(snap.rows[0].agents[0].helpers.len(), 1);
    assert_eq!(snap.loose.len(), 1);
    assert_eq!(snap.loose[0].panel_id, local_loose);
    assert_eq!(snap.loose[0].name, "Loose Agent");
}

fn poll_one_story_action_reply(
    app: &mut crate::app::HorizonApp,
    handle: &horizon_core::stories::StoryActionHandle,
) -> horizon_sync_protocol::StoryActionReply {
    let ctx = egui::Context::default();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        app.poll_inbound_story_actions(&ctx);
        if let Some(reply) = handle.take_replies().into_iter().next() {
            return reply;
        }
        assert!(Instant::now() < deadline, "timed out waiting for StoryActionReply");
        std::thread::yield_now();
    }
}

#[test]
fn story_action_start_opens_panel_replaces_model_args_and_preserves_permission_flags() {
    use horizon_core::PresetConfig;
    use horizon_core::stories::IncomingStoryAction;
    use horizon_sync_protocol::{
        AgentModelCatalog, AgentModelOption, PanelKind as ProtoPanelKind, StoryActionKind, StoryActionRequest,
        StoryActionStart, StoryActionStatus, StorySettings,
    };

    let (temp, mut app) = test_app();
    app.template_config.sync.mode = SyncMode::Home;
    let work_dir = temp.path().join("project");
    std::fs::create_dir_all(&work_dir).expect("mkdir");
    let ws = app.board.create_workspace("Work");
    app.board.set_workspace_directory(ws, Some(&work_dir));
    let ws_local_id = app.board.workspace(ws).expect("ws").local_id.clone();

    app.presets = vec![PresetConfig {
        name: "Claude Code".into(),
        alias: None,
        kind: PanelKind::Claude,
        command: Some("/bin/true".into()),
        args: vec![
            "--model".into(),
            "haiku".into(),
            "--permission-mode".into(),
            "acceptEdits".into(),
        ],
        resume: horizon_core::PanelResume::default(),
        ssh_connection: None,
    }];
    app.publish_story_presets();

    let handle = app.story_actions();
    let catalog = vec![AgentModelCatalog {
        node_id: "node-home".into(),
        kind: ProtoPanelKind::Claude as i32,
        models: vec![AgentModelOption {
            id: "opus".into(),
            label: "Opus".into(),
            efforts: vec!["high".into()],
            default_effort: "high".into(),
            ..AgentModelOption::default()
        }],
        ..AgentModelCatalog::default()
    }];
    assert!(handle.submit_action(IncomingStoryAction {
        node_id: "node-home".into(),
        request_id: 1,
        device_id: "dev-1".into(),
        workspace_cwd: Some(work_dir.clone()),
        active_folders: vec![work_dir.clone()],
        granted_folders: Vec::new(),
        catalogs: catalog,
        req: StoryActionRequest {
            node_id: "node-home".into(),
            request_id: 1,
            action_id: [1; 16].to_vec(),
            action: Some(StoryActionKind::Start(StoryActionStart {
                words: "Add tests".into(),
                workspace_id: ws_local_id,
                cwd: work_dir.to_string_lossy().into_owned(),
                settings: Some(StorySettings {
                    agent: ProtoPanelKind::Claude as i32,
                    model: "opus".into(),
                    effort: "high".into(),
                    speed: "normal".into(),
                    ..StorySettings::default()
                }),
            })),
        },
        now_ms: 10_000,
    }));

    let reply = poll_one_story_action_reply(&mut app, &handle);
    assert_eq!(reply.status(), StoryActionStatus::Ok);
    let created = app
        .board
        .panels
        .iter()
        .find(|p| p.local_id == reply.panel_id)
        .expect("panel created on board");
    assert_eq!(
        created.launch_args,
        vec![
            "--permission-mode",
            "acceptEdits",
            "--model",
            "opus",
            "--effort",
            "high",
        ]
    );
    assert!(app.stories.shutdown());
}

#[test]
fn story_action_failed_open_keeps_story_waits_and_make_from_panel_uses_panel_name_and_newest_ask() {
    use horizon_core::PresetConfig;
    use horizon_core::stories::IncomingStoryAction;
    use horizon_sync_protocol::{
        PanelKind as ProtoPanelKind, StoryActionKind, StoryActionMakeFromPanel, StoryActionRequest, StoryActionStart,
        StoryActionStatus, StorySettings,
    };

    let (temp, mut app) = test_app();
    app.template_config.sync.mode = SyncMode::Home;
    let work_dir = temp.path().join("project");
    std::fs::create_dir_all(&work_dir).expect("mkdir");
    let ws = app.board.create_workspace("Work");
    app.board.set_workspace_directory(ws, Some(&work_dir));
    app.presets = vec![PresetConfig {
        name: "Claude Code".into(),
        alias: None,
        kind: PanelKind::Claude,
        command: Some("/bin/true".into()),
        args: Vec::new(),
        resume: horizon_core::PanelResume::default(),
        ssh_connection: None,
    }];
    app.publish_story_presets();

    let handle = app.story_actions();
    assert!(handle.submit_action(IncomingStoryAction {
        node_id: "node-home".into(),
        request_id: 2,
        device_id: "dev-1".into(),
        workspace_cwd: Some(work_dir.clone()),
        active_folders: vec![work_dir.clone()],
        granted_folders: Vec::new(),
        catalogs: Vec::new(),
        req: StoryActionRequest {
            node_id: "node-home".into(),
            request_id: 2,
            action_id: [2; 16].to_vec(),
            action: Some(StoryActionKind::Start(StoryActionStart {
                words: "Will fail open".into(),
                workspace_id: "ws-does-not-exist".into(),
                cwd: work_dir.to_string_lossy().into_owned(),
                settings: Some(StorySettings {
                    agent: ProtoPanelKind::Claude as i32,
                    ..StorySettings::default()
                }),
            })),
        },
        now_ms: 11_000,
    }));
    let fail_reply = poll_one_story_action_reply(&mut app, &handle);
    assert_eq!(fail_reply.status(), StoryActionStatus::NotFound);
    assert!(!fail_reply.story_id.is_empty());

    let loose_pid = app
        .board
        .create_panel(
            PanelOptions {
                name: Some("Loose Helper".into()),
                kind: PanelKind::Claude,
                command: Some("/bin/true".into()),
                ..PanelOptions::default()
            },
            ws,
        )
        .expect("loose panel");
    let loose_local = app.board.panel(loose_pid).expect("panel").local_id.clone();
    app.sync
        .published
        .agent_why
        .observe_for_test(&loose_local, Some(ask_only_summary("Inspect build logs")));
    assert!(handle.submit_action(IncomingStoryAction {
        node_id: "node-home".into(),
        request_id: 3,
        device_id: "dev-1".into(),
        workspace_cwd: None,
        active_folders: Vec::new(),
        granted_folders: Vec::new(),
        catalogs: Vec::new(),
        req: StoryActionRequest {
            node_id: "node-home".into(),
            request_id: 3,
            action_id: [3; 16].to_vec(),
            action: Some(StoryActionKind::MakeFromPanel(StoryActionMakeFromPanel {
                panel_id: loose_local,
            })),
        },
        now_ms: 12_000,
    }));
    let make_reply = poll_one_story_action_reply(&mut app, &handle);
    assert_eq!(make_reply.status(), StoryActionStatus::Ok);
    assert!(app.stories.shutdown());

    let store = StoryStore::open(&app.session_store.home().stories_path()).expect("open store");
    let failed_story = store.load_story(&fail_reply.story_id).expect("load").expect("kept");
    assert_eq!(failed_story.state, StoryState::Waits);
    assert_eq!(failed_story.waits.as_deref(), Some("workspace not found"));
    let made_story = store.load_story(&make_reply.story_id).expect("load").expect("made");
    assert_eq!(made_story.title, "Loose Helper");
    assert_eq!(made_story.words, "Inspect build logs");
}

#[test]
fn story_presets_follow_each_change_of_the_agent_presets() {
    use horizon_core::PresetConfig;

    let (_temp, mut app) = test_app();
    let preset = |name: &str, kind: PanelKind, args: &[&str]| PresetConfig {
        name: name.into(),
        alias: None,
        kind,
        command: None,
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        resume: horizon_core::PanelResume::default(),
        ssh_connection: None,
    };
    let names = |app: &crate::app::HorizonApp| -> Vec<(String, usize)> {
        let presets = app.story_actions().presets();
        presets.iter().map(|p| (p.name.clone(), p.args.len())).collect()
    };
    let claude = preset("Claude Code", PanelKind::Claude, &[]);
    let codex = preset("Codex", PanelKind::Codex, &["--no-alt-screen"]);
    let shell = preset("Shell", PanelKind::Shell, &[]);

    app.presets = vec![shell.clone(), claude.clone(), codex.clone()];
    app.publish_story_presets();
    assert_eq!(names(&app), [("Claude Code".to_owned(), 0), ("Codex".to_owned(), 1)]);
    let first = app.story_actions().presets();
    app.publish_story_presets();
    assert!(
        std::sync::Arc::ptr_eq(&first, &app.story_actions().presets()),
        "no change, no new list"
    );

    app.presets = vec![shell.clone(), claude.clone()];
    app.publish_story_presets();
    assert_eq!(names(&app), [("Claude Code".to_owned(), 0)]);
    app.presets = vec![
        shell,
        preset("Claude Code", PanelKind::Claude, &["--model", "opus"]),
        codex,
    ];
    app.publish_story_presets();
    assert_eq!(names(&app), [("Claude Code".to_owned(), 2), ("Codex".to_owned(), 1)]);
    app.presets.clear();
    app.publish_story_presets();
    assert!(names(&app).is_empty());
}
