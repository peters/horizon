use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_conversation::{BlockId, LaneMark, LaneState, LaneStep, LaneSummary, WhyAsk, WhySummary};
use horizon_core::agent_work::{
    HelperState, PullRequestSource, RepositoryName, SessionHelper, SessionHelpers, SessionPullRequests, TokenTotals,
    TurnLedger,
};
use horizon_core::stories::{SESSION_WORK_TOKEN_INTERVAL, StoryRecorder, StoryState, StoryStore};
use horizon_core::{BackgroundWork, PanelKind, PanelOptions, SyncMode};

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
