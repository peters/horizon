use std::time::{Duration, Instant};

use horizon_sync_protocol::{Attention as ProtoAttention, StoryState as ProtoStoryState};
use rusqlite::Connection;

use crate::agent_work::sync_why::AgentLaneState;
use crate::agent_work::{PullRequestSource, RepositoryName, SessionPullRequests, SessionShows};
use crate::{BackgroundWork, PanelKind};

use super::super::feed::{RevisionCounter, STORY_SNAPSHOT_INTERVAL, StoryFeed, StoryFeedState};
use super::super::worker_state::{WorkerContext, WorkerState, handle_worker_event_with_feed, publish_snapshot_if_due};
use super::super::{
    KnownPullRequest, LivePanelFacts, PullRequestListSlot, PullRequestPresentFacts, STORY_EXIT_FLUSH_TIMEOUT,
    SessionWorkFacts, StoryEvent, StoryPullRequestState, StoryRecorder,
};
use super::{make_facts, make_lane, make_why};

fn panel_observed(panel: &str, slug: &str, title: &str, now_ms: i64) -> StoryEvent {
    let lane = make_lane(slug, AgentLaneState::Working, title);
    StoryEvent::PanelObserved(Box::new(make_facts(
        panel,
        "claude",
        "sess-1",
        "/home/person/example-board",
        Some(make_why(title, title, Some(lane))),
        now_ms,
    )))
}

#[test]
fn no_reader_builds_no_snapshot_and_first_request_builds_one() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    let slot = PullRequestListSlot::new();
    let bg = BackgroundWork::new();
    let (feed, writer) = StoryFeed::channel(std::sync::Arc::new(|| {}));
    let actions = super::super::StoryActionHandle::noop_for_test();
    let ctx = WorkerContext {
        path: &path,
        max_stories: 100,
        pr_slot: &slot,
        feed_writer: &writer,
        actions: &actions,
        background: &bg,
    };
    let mut state = WorkerState::with_revisions(RevisionCounter::from_seed(10_000));
    let t0 = Instant::now();

    handle_worker_event_with_feed(&ctx, &mut state, &panel_observed("p-1", "s1", "First story", 1_000), t0);
    handle_worker_event_with_feed(
        &ctx,
        &mut state,
        &StoryEvent::LivePanels(vec![LivePanelFacts {
            panel: "p-1".to_owned(),
            name: "Agent".to_owned(),
            kind: PanelKind::Claude,
            session_id: "sess-1".to_owned(),
            attention: ProtoAttention::NeedsYou,
            context_tokens: 1_234,
            model: "claude-sonnet-4-6".to_owned(),
            effort: "high".to_owned(),
            helpers: Vec::new(),
            helpers_complete: true,
            updated_ms: 60_000,
        }]),
        t0,
    );

    assert_eq!(feed.snapshots_built(), 0, "no snapshot may be built without a reader");
    assert_eq!(feed.state(), StoryFeedState::Loading);

    // Home attaches a reader: still Loading until the first request arrives.
    let reader = feed.open_reader();
    assert_eq!(reader.state(), StoryFeedState::Loading);
    assert_eq!(feed.snapshots_built(), 0);

    // First request sees Loading, requests a snapshot, and the worker builds one.
    reader.request_snapshot();
    publish_snapshot_if_due(&ctx, &mut state, t0);
    assert_eq!(feed.snapshots_built(), 1);
    let StoryFeedState::Ready(snap) = reader.state() else {
        panic!("expected Ready snapshot after request");
    };
    assert_eq!(snap.rows.len(), 1);
    assert_eq!(snap.rows[0].title, "First story");
    assert_eq!(snap.rows[0].state(), ProtoStoryState::NeedsYou);

    // Dropping the last reader clears Ready back to Loading and stops future builds.
    drop(reader);
    assert_eq!(feed.state(), StoryFeedState::Loading);
    handle_worker_event_with_feed(
        &ctx,
        &mut state,
        &panel_observed("p-1", "s1", "Updated while offline", 2_000),
        t0 + Duration::from_secs(5),
    );
    assert_eq!(
        feed.snapshots_built(),
        1,
        "must not build snapshots after the last reader dropped"
    );
}

#[test]
fn off_store_publishes_off_state_on_newer_schema_version() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    {
        let conn = Connection::open(&path).expect("open");
        conn.execute_batch("PRAGMA user_version = 99;").expect("v99");
    }

    let bg = BackgroundWork::new();
    let mut recorder = StoryRecorder::with_limits_and_revisions(path, bg, 16, 100, RevisionCounter::from_seed(55));
    let feed = recorder.feed();
    let reader = feed.open_reader();
    assert_eq!(reader.state(), StoryFeedState::Loading);

    // Requesting a snapshot wakes the worker lazily even before any UI board event.
    reader.request_snapshot();
    let deadline = Instant::now() + Duration::from_secs(5);
    while reader.state() == StoryFeedState::Loading {
        assert!(
            Instant::now() < deadline,
            "worker never transitioned newer schema store to Off"
        );
        std::thread::yield_now();
    }
    assert_eq!(reader.state(), StoryFeedState::Off);
    assert!(recorder.shutdown(STORY_EXIT_FLUSH_TIMEOUT));
}

#[test]
fn snapshot_rate_limits_to_once_per_second_and_unchanged_content_keeps_revision() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    let slot = PullRequestListSlot::new();
    let bg = BackgroundWork::new();
    let (feed, writer) = StoryFeed::channel(std::sync::Arc::new(|| {}));
    let actions = super::super::StoryActionHandle::noop_for_test();
    let ctx = WorkerContext {
        path: &path,
        max_stories: 100,
        pr_slot: &slot,
        feed_writer: &writer,
        actions: &actions,
        background: &bg,
    };
    let mut state = WorkerState::with_revisions(RevisionCounter::from_seed(1_000));
    let reader = feed.open_reader();
    let t0 = Instant::now();

    handle_worker_event_with_feed(&ctx, &mut state, &panel_observed("p-1", "s1", "V1", 1_000), t0);
    let rev1 = match reader.state() {
        StoryFeedState::Ready(snap) => {
            assert_eq!(snap.rows[0].title, "V1");
            snap.revision
        }
        other => panic!("expected Ready, got {other:?}"),
    };
    assert_eq!(feed.snapshots_built(), 1);

    // Update within 1s is throttled.
    handle_worker_event_with_feed(
        &ctx,
        &mut state,
        &panel_observed("p-1", "s1", "V2", 1_500),
        t0 + Duration::from_millis(400),
    );
    assert_eq!(
        feed.snapshots_built(),
        1,
        "must not rebuild faster than once per second"
    );

    // Once 1s passes, the deferred snapshot publishes with a new revision.
    publish_snapshot_if_due(&ctx, &mut state, t0 + STORY_SNAPSHOT_INTERVAL);
    assert_eq!(feed.snapshots_built(), 2);
    let rev2 = match reader.state() {
        StoryFeedState::Ready(snap) => {
            assert_eq!(snap.rows[0].title, "V2");
            snap.revision
        }
        other => panic!("expected Ready, got {other:?}"),
    };
    assert_eq!(rev2, rev1 + 1);

    // LivePanels writes zero rows to SQLite and unchanged content keeps revision.
    let writes_before = state.store_write_count();
    let live_event = StoryEvent::LivePanels(vec![LivePanelFacts {
        panel: "p-1".to_owned(),
        name: "Agent".to_owned(),
        kind: PanelKind::Claude,
        session_id: "sess-1".to_owned(),
        attention: ProtoAttention::Working,
        context_tokens: 0,
        model: String::new(),
        effort: String::new(),
        helpers: Vec::new(),
        helpers_complete: false,
        updated_ms: 60_000,
    }]);
    handle_worker_event_with_feed(&ctx, &mut state, &live_event, t0 + STORY_SNAPSHOT_INTERVAL * 2);
    assert_eq!(
        state.store_write_count(),
        writes_before,
        "LivePanels must never write to SQLite"
    );
    // Live panel with empty model/effort/context/helpers and Working attention produces identical wire StoryRow.
    let rev_after_noop_live = match reader.state() {
        StoryFeedState::Ready(snap) => snap.revision,
        other => panic!("expected Ready, got {other:?}"),
    };
    assert_eq!(
        rev_after_noop_live, rev2,
        "unchanged snapshot content must not advance revision"
    );

    // Explicit refresh request with unchanged store content keeps revision too.
    reader.request_snapshot();
    publish_snapshot_if_due(&ctx, &mut state, t0 + STORY_SNAPSHOT_INTERVAL * 3);
    let rev_after_refresh = match reader.state() {
        StoryFeedState::Ready(snap) => snap.revision,
        other => panic!("expected Ready, got {other:?}"),
    };
    assert_eq!(rev_after_refresh, rev2);
}

#[test]
fn restart_gives_different_revision_and_keeps_closed_panel_story() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");

    // First process records a story, closes the panel, and publishes a snapshot.
    let rev_proc1 = {
        let bg = BackgroundWork::new();
        let mut recorder =
            StoryRecorder::with_limits_and_revisions(path.clone(), bg, 16, 100, RevisionCounter::from_seed(111_111));
        let feed = recorder.feed();
        let reader = feed.open_reader();
        recorder.send(panel_observed("p-1", "persisted", "Survives restart", 1_000));
        recorder.send(StoryEvent::PanelClosed {
            panel: "p-1".to_owned(),
            ended_ms: 2_000,
        });
        assert!(recorder.shutdown(STORY_EXIT_FLUSH_TIMEOUT));
        match reader.state() {
            StoryFeedState::Ready(snap) => {
                assert_eq!(snap.rows.len(), 1);
                snap.revision
            }
            other => panic!("expected Ready on process 1, got {other:?}"),
        }
    };

    // Second process opens the same store with a different random seed and no board events.
    let bg = BackgroundWork::new();
    let mut recorder2 =
        StoryRecorder::with_limits_and_revisions(path, bg, 16, 100, RevisionCounter::from_seed(999_999));
    let feed2 = recorder2.feed();
    let reader2 = feed2.open_reader();
    reader2.request_snapshot();
    let deadline = Instant::now() + Duration::from_secs(5);
    let snap2 = loop {
        if let StoryFeedState::Ready(snap) = reader2.state() {
            break snap;
        }
        assert!(Instant::now() < deadline, "process 2 never built initial snapshot");
        std::thread::yield_now();
    };
    assert_ne!(snap2.revision, rev_proc1, "restarted process must get a new revision");
    assert_eq!(snap2.rows.len(), 1);
    assert_eq!(snap2.rows[0].title, "Survives restart");
    assert!(
        snap2.rows[0].agents[0].panel_id.is_empty(),
        "closed panel must have empty panel_id after restart"
    );
    assert!(recorder2.shutdown(STORY_EXIT_FLUSH_TIMEOUT));
}

#[test]
fn a_picture_that_arrives_later_gives_a_new_revision_without_a_store_write() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    let slot = PullRequestListSlot::new();
    let bg = BackgroundWork::new();
    let (feed, writer) = StoryFeed::channel(std::sync::Arc::new(|| {}));
    let actions = super::super::StoryActionHandle::noop_for_test();
    let ctx = WorkerContext {
        path: &path,
        max_stories: 100,
        pr_slot: &slot,
        feed_writer: &writer,
        actions: &actions,
        background: &bg,
    };
    let mut state = WorkerState::with_revisions(RevisionCounter::from_seed(1_000));
    let reader = feed.open_reader();
    let t0 = Instant::now();
    let known = |has_picture, summary: &str| KnownPullRequest {
        repository: RepositoryName::parse("example/board").expect("repo"),
        number: 7,
        title: "Add board".to_owned(),
        branch: "feat/board".to_owned(),
        state: StoryPullRequestState::Open,
        created_ms: Some(1_050),
        updated_ms: Some(1_100),
        finished_ms: None,
        present: PullRequestPresentFacts {
            has_picture,
            summary: summary.to_owned(),
            ..PullRequestPresentFacts::default()
        },
    };
    let shown = || match reader.state() {
        StoryFeedState::Ready(snap) => {
            let pr = snap.rows[0].prs[0].row.clone().expect("row");
            (snap.revision, pr.has_picture, pr.summary)
        }
        other => panic!("expected Ready, got {other:?}"),
    };

    handle_worker_event_with_feed(&ctx, &mut state, &panel_observed("p-1", "s1", "V1", 1_000), t0);
    let mut pull_requests = SessionPullRequests::default();
    pull_requests.record(
        RepositoryName::parse("example/board"),
        7,
        None,
        Some(1_060),
        PullRequestSource::Opened,
    );
    let work = StoryEvent::SessionWork(Box::new(SessionWorkFacts {
        panel: "p-1".to_owned(),
        agent: "claude".to_owned(),
        session_id: "sess-1".to_owned(),
        folder: "/example/board".to_owned(),
        pull_requests,
        shows: SessionShows::default(),
        tokens: None,
        tokens_complete: false,
        now_ms: 1_200,
    }));
    let _ = slot.replace(vec![known(false, "Initial summary")]);
    handle_worker_event_with_feed(&ctx, &mut state, &work, t0 + STORY_SNAPSHOT_INTERVAL);
    let (before, has_picture, _) = shown();
    assert!(!has_picture);

    // Persisted media presence (`has_picture`) updates both the snapshot and stories.sqlite.
    let writes_before_picture = state.store_write_count();
    let _ = slot.replace(vec![known(true, "Initial summary")]);
    let updated = StoryEvent::PullRequestsUpdated;
    handle_worker_event_with_feed(&ctx, &mut state, &updated, t0 + STORY_SNAPSHOT_INTERVAL * 2);
    assert_eq!(shown(), (before + 1, true, "Initial summary".to_owned()));
    assert_eq!(
        state.store_write_count(),
        writes_before_picture + 1,
        "has_picture is persisted in stories.sqlite"
    );

    // A present-only fact (`summary`) changes the revision with zero store writes.
    let writes_before_summary = state.store_write_count();
    let _ = slot.replace(vec![known(true, "Updated summary")]);
    handle_worker_event_with_feed(&ctx, &mut state, &updated, t0 + STORY_SNAPSHOT_INTERVAL * 3);
    assert_eq!(shown(), (before + 2, true, "Updated summary".to_owned()));
    assert_eq!(
        state.store_write_count(),
        writes_before_summary,
        "present-only summary change must not write to SQLite"
    );

    // The same list again changes nothing.
    let _ = slot.replace(vec![known(true, "Updated summary")]);
    handle_worker_event_with_feed(&ctx, &mut state, &updated, t0 + STORY_SNAPSHOT_INTERVAL * 4);
    assert_eq!(shown(), (before + 2, true, "Updated summary".to_owned()));
}
