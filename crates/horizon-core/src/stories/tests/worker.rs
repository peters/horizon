use std::collections::BTreeMap;
use std::fs;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

use crate::agent_work::sync_why::{AgentLaneMark, AgentLaneState};
use crate::agent_work::{PullRequestSource, RepositoryName, SessionPullRequests, SessionShows, TokenTotals};
use crate::{BackgroundWork, WorkSource};

use super::super::worker::{WorkerState, handle_worker_event};
use super::super::{
    KnownPullRequest, MAX_CACHED_WORK_PANELS, PullRequestListSlot, PullRequestPresentFacts, STORY_EXIT_FLUSH_TIMEOUT,
    SessionWorkFacts, StoryEvent, StoryPullRequestState, StoryRecorder, StoryStore,
};
use super::{make_facts, make_lane, make_step, make_why};

pub(super) fn capture_tracing<F: FnOnce()>(f: F) -> Vec<BTreeMap<String, String>> {
    struct Recorder(BTreeMap<String, String>);
    impl Visit for Recorder {
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            self.0.insert(field.name().to_owned(), format!("{value:?}"));
        }
        fn record_str(&mut self, field: &Field, value: &str) {
            self.0.insert(field.name().to_owned(), value.to_owned());
        }
    }

    struct Capture(Arc<Mutex<Vec<BTreeMap<String, String>>>>);
    impl Subscriber for Capture {
        fn enabled(&self, _: &Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &Attributes<'_>) -> Id {
            Id::from_u64(1)
        }
        fn record(&self, _: &Id, _: &Record<'_>) {}
        fn record_follows_from(&self, _: &Id, _: &Id) {}
        fn event(&self, event: &Event<'_>) {
            let mut rec = Recorder(BTreeMap::new());
            event.record(&mut rec);
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(rec.0);
        }
        fn enter(&self, _: &Id) {}
        fn exit(&self, _: &Id) {}
    }

    let events = Arc::new(Mutex::new(Vec::new()));
    tracing::subscriber::with_default(Capture(Arc::clone(&events)), f);
    let guard = events.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.clone()
}

#[test]
fn full_channel_marks_panel_and_loses_no_last_value() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    let bg = BackgroundWork::new();
    let mut recorder = StoryRecorder::with_limits(path.clone(), bg.clone(), 2, 100);

    let (release_tx, release_rx) = mpsc::channel();
    assert!(recorder.hold_for_test(release_rx));

    // Fill the bounded channel while the worker is held on `Hold`.
    for idx in 0..2 {
        let panel = format!("filler-{idx}");
        let facts = make_facts(
            &panel,
            "claude",
            "sess-f",
            "/example/board",
            Some(make_why("Filler ask", "Filler ask", None)),
            1_000 + i64::from(idx),
        );
        recorder.send(StoryEvent::PanelObserved(Box::new(facts)));
    }

    // Channel is now full: send three updates for `panel-overflow` without blocking.
    for (idx, ask) in [(1, "First value"), (2, "Second value"), (3, "Final newest value")] {
        let lane = make_lane("overflow", AgentLaneState::Working, ask);
        let facts = make_facts(
            "panel-overflow",
            "claude",
            "sess-o",
            "/example/board",
            Some(make_why(ask, ask, Some(lane))),
            2_000 + idx,
        );
        recorder.send(StoryEvent::PanelObserved(Box::new(facts)));
    }

    assert!(recorder.has_pending(), "overflow panel must be marked pending");
    assert_eq!(recorder.pending_panel_count(), 1);

    // Release the worker and wait for it to drain the queued filler events.
    drop(release_tx);
    let deadline = Instant::now() + Duration::from_secs(5);
    while recorder.has_pending() {
        assert!(Instant::now() < deadline, "pending panel never drained");
        recorder.flush_pending();
        std::thread::yield_now();
    }

    assert!(recorder.shutdown(STORY_EXIT_FLUSH_TIMEOUT));
    assert_eq!(bg.in_flight_for(WorkSource::Stories), 0);

    let store = StoryStore::open(&path).expect("reopen");
    let stories = store.recent(10).expect("recent");
    let overflow = stories
        .iter()
        .find(|s| s.slug.as_deref() == Some("overflow"))
        .expect("overflow story persisted");
    assert_eq!(overflow.title, "Final newest value");
    assert_eq!(overflow.newest_words, "Final newest value");
}

#[test]
fn full_channel_drops_an_unsent_end_when_the_panel_is_observed_again() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    let bg = BackgroundWork::new();
    let mut recorder = StoryRecorder::with_limits(path.clone(), bg, 1, 100);
    let observed = |ask: &str, now_ms| {
        let lane = make_lane("returns", AgentLaneState::Working, ask);
        StoryEvent::PanelObserved(Box::new(make_facts(
            "panel-returns",
            "claude",
            "sess-r",
            "/example/board",
            Some(make_why(ask, ask, Some(lane))),
            now_ms,
        )))
    };

    let (release_tx, release_rx) = mpsc::channel();
    assert!(recorder.hold_for_test(release_rx));

    // Fill the channel, then end and close the panel, and then observe it again.
    recorder.send(StoryEvent::PanelClosed {
        panel: "filler".to_owned(),
        ended_ms: 1_000,
    });
    recorder.send(observed("Before", 2_000));
    recorder.send(StoryEvent::SessionEnded {
        panel: "panel-returns".to_owned(),
        agent: "claude".to_owned(),
        session_id: "sess-r".to_owned(),
        ended_ms: 2_100,
    });
    recorder.send(StoryEvent::PanelClosed {
        panel: "panel-returns".to_owned(),
        ended_ms: 2_200,
    });
    recorder.send(observed("After", 2_300));
    assert_eq!(recorder.pending_panel_count(), 1);

    drop(release_tx);
    let deadline = Instant::now() + Duration::from_secs(5);
    while recorder.has_pending() {
        assert!(Instant::now() < deadline, "pending panel never drained");
        recorder.flush_pending();
        std::thread::yield_now();
    }
    assert!(recorder.shutdown(STORY_EXIT_FLUSH_TIMEOUT));

    // Read the rows directly: a new open of the store ends every live row.
    let conn = rusqlite::Connection::open(&path).expect("open database");
    let (title, ended_ms): (String, Option<i64>) = conn
        .query_row(
            "SELECT st.title, ss.ended_ms FROM stories st JOIN story_sessions ss ON ss.story_id = st.id",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("one story with one session");
    assert_eq!(title, "After");
    assert_eq!(ended_ms, None, "the panel is live, so its session row must be live");
}

#[test]
fn full_channel_never_loses_pull_request_slot_update() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    let bg = BackgroundWork::new();
    let mut recorder = StoryRecorder::with_limits(path.clone(), bg, 1, 100);
    let sink = recorder.pull_request_sink();

    let (release_tx, release_rx) = mpsc::channel();
    assert!(recorder.hold_for_test(release_rx));

    // Fill the single-slot channel with the story creation.
    let lane = make_lane("slot-test", AgentLaneState::Working, "Slot test");
    recorder.send(StoryEvent::PanelObserved(Box::new(make_facts(
        "panel-slot",
        "claude",
        "sess-slot",
        "/example/board",
        Some(make_why("Slot test", "Slot test", Some(lane))),
        1_000,
    ))));

    // Queue a linked PR (pending because channel is full).
    let mut prs = SessionPullRequests::default();
    prs.record(
        RepositoryName::parse("example/board"),
        77,
        Some("feat/slot"),
        Some(1_100),
        PullRequestSource::Linked,
    );
    recorder.send(StoryEvent::SessionWork(Box::new(SessionWorkFacts {
        panel: "panel-slot".to_owned(),
        agent: "claude".to_owned(),
        session_id: "sess-slot".to_owned(),
        folder: "/example/board".to_owned(),
        pull_requests: prs,
        shows: SessionShows::default(),
        tokens: None,
        tokens_complete: false,
        now_ms: 1_200,
    })));

    // While channel is full, publish two PR lists; newest must win and nothing is lost.
    sink.publish(vec![KnownPullRequest {
        repository: RepositoryName::parse("example/board").expect("repo"),
        number: 77,
        title: "Stale title".to_owned(),
        branch: "feat/slot".to_owned(),
        state: StoryPullRequestState::Open,
        created_ms: Some(1_050),
        updated_ms: Some(1_150),
        finished_ms: None,
        present: PullRequestPresentFacts::default(),
    }]);
    sink.publish(vec![KnownPullRequest {
        repository: RepositoryName::parse("example/board").expect("repo"),
        number: 77,
        title: "Merged slot title".to_owned(),
        branch: "feat/slot".to_owned(),
        state: StoryPullRequestState::Merged,
        created_ms: Some(1_050),
        updated_ms: Some(1_300),
        finished_ms: Some(1_300),
        present: PullRequestPresentFacts::default(),
    }]);

    drop(release_tx);
    let deadline = Instant::now() + Duration::from_secs(5);
    while recorder.has_pending() {
        assert!(Instant::now() < deadline, "pending work never drained");
        recorder.flush_pending();
        std::thread::yield_now();
    }
    assert!(recorder.shutdown(STORY_EXIT_FLUSH_TIMEOUT));

    let store = StoryStore::open(&path).expect("reopen");
    let stories = store.recent(10).expect("recent");
    assert_eq!(stories.len(), 1);
    assert_eq!(stories[0].pull_requests.len(), 1);
    assert_eq!(stories[0].pull_requests[0].title, "Merged slot title");
    assert_eq!(stories[0].pull_requests[0].state, StoryPullRequestState::Merged);
    assert_eq!(stories[0].pieces.len(), 1);
    assert_eq!(stories[0].pieces[0].title, "Merged slot title");
}

fn make_work_event(
    panel: &str,
    session_id: &str,
    pr: Option<(&str, u64, &str, i64)>,
    tokens: Option<TokenTotals>,
    now_ms: i64,
) -> StoryEvent {
    let mut prs = SessionPullRequests::default();
    if let Some((repo, num, branch, seen_ms)) = pr {
        prs.record(
            RepositoryName::parse(repo),
            num,
            Some(branch),
            Some(seen_ms),
            PullRequestSource::Opened,
        );
    }
    StoryEvent::SessionWork(Box::new(SessionWorkFacts {
        panel: panel.to_owned(),
        agent: "claude".to_owned(),
        session_id: session_id.to_owned(),
        folder: "/example/board".to_owned(),
        pull_requests: prs,
        shows: SessionShows::default(),
        tokens,
        tokens_complete: tokens.is_some(),
        now_ms,
    }))
}

#[test]
fn worker_caches_session_work_before_story_and_bounds_to_256_panels() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    let slot = PullRequestListSlot::new();
    let mut state = WorkerState::default();

    let early = make_work_event(
        "panel-early",
        "sess-early",
        Some(("example/board", 12, "feat/early", 1_000)),
        Some(TokenTotals {
            input: 400,
            cache_write: 100,
            cache_read: 500,
            output: 50,
        }),
        1_000,
    );
    handle_worker_event(&path, 100, &slot, &mut state, &early);
    assert_eq!(state.cached_work_len(), 1);

    for idx in 0..(MAX_CACHED_WORK_PANELS + 15) {
        let filler = make_work_event(
            &format!("filler-panel-{idx}"),
            &format!("sess-filler-{idx}"),
            None,
            None,
            2_000 + i64::try_from(idx).unwrap_or(0),
        );
        handle_worker_event(&path, 100, &slot, &mut state, &filler);
    }
    assert_eq!(state.cached_work_len(), MAX_CACHED_WORK_PANELS);

    let replay_work = make_work_event(
        "panel-replay",
        "sess-replay",
        Some(("example/board", 42, "feat/replay", 5_000)),
        Some(TokenTotals {
            input: 1_000,
            cache_write: 200,
            cache_read: 3_000,
            output: 300,
        }),
        5_000,
    );
    handle_worker_event(&path, 100, &slot, &mut state, &replay_work);
    assert_eq!(state.cached_work_len(), MAX_CACHED_WORK_PANELS);

    let mut lane = make_lane("replay-slug", AgentLaneState::Working, "Replay story");
    lane.steps = vec![make_step("Build replay", AgentLaneMark::Working, "")];
    let observed = StoryEvent::PanelObserved(Box::new(make_facts(
        "panel-replay",
        "claude",
        "sess-replay",
        "/example/board",
        Some(make_why("Replay ask", "Replay ask", Some(lane))),
        5_100,
    )));
    handle_worker_event(&path, 100, &slot, &mut state, &observed);

    let store = StoryStore::open(&path).expect("reopen");
    let stories = store.recent(10).expect("recent");
    assert_eq!(stories.len(), 1);
    assert_eq!(stories[0].pull_requests.len(), 1);
    assert_eq!(stories[0].pull_requests[0].number, 42);
    assert_eq!(stories[0].pull_requests[0].step_key.as_deref(), Some("build replay"));
    assert_eq!(
        stories[0].tokens.map(|t| (t.totals.total(), t.complete)),
        Some((4_500, true))
    );
}

#[test]
fn exit_flush_respects_timeout_limit() {
    assert_eq!(STORY_EXIT_FLUSH_TIMEOUT, Duration::from_secs(2));

    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    let bg = BackgroundWork::new();
    let mut recorder = StoryRecorder::new(path, bg);

    let (release_tx, release_rx) = mpsc::channel();
    assert!(recorder.hold_for_test(release_rx));

    let started = Instant::now();
    let drained = recorder.shutdown(Duration::from_millis(80));
    let elapsed = started.elapsed();

    // Release the worker thread before asserting so it exits cleanly.
    drop(release_tx);

    assert!(!drained, "held worker must time out instead of hanging exit");
    assert!(
        elapsed >= Duration::from_millis(60) && elapsed < Duration::from_secs(2),
        "shutdown should respect the bounded limit (elapsed: {elapsed:?})"
    );
}

#[test]
fn worker_logs_newer_schema_version_once_and_records_nothing() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    {
        let conn = Connection::open(&path).expect("create v9");
        conn.execute_batch("PRAGMA user_version = 9;").expect("set v9");
    }
    let before = fs::read(&path).expect("before");

    let events = capture_tracing(|| {
        let slot = PullRequestListSlot::new();
        let mut state = WorkerState::default();
        for idx in 0..5 {
            let facts = make_facts(
                "panel-1",
                "claude",
                "sess-1",
                "/example/board",
                Some(make_why("Ask", &format!("Ask {idx}"), None)),
                1_000 + idx,
            );
            handle_worker_event(
                &path,
                100,
                &slot,
                &mut state,
                &StoryEvent::PanelObserved(Box::new(facts)),
            );
        }
    });

    let newer_warnings = events
        .iter()
        .filter(|fields| {
            fields
                .get("message")
                .is_some_and(|msg| msg.contains("newer schema version"))
        })
        .count();
    assert_eq!(
        newer_warnings, 1,
        "newer schema version must be logged once: {events:?}"
    );
    assert_eq!(fs::read(&path).expect("after"), before);
}

fn run_canary_story_events(path: &std::path::Path) {
    let slot = PullRequestListSlot::new();
    let mut state = WorkerState::default();
    let mut lane = make_lane("canary-slug-secret", AgentLaneState::NeedsYou, "CANARY_TITLE_SECRET");
    lane.next = "CANARY_NEXT_SECRET".to_owned();
    lane.waits = "CANARY_WAITS_SECRET".to_owned();
    lane.steps = vec![make_step(
        "CANARY_STEP_SECRET",
        AgentLaneMark::Done,
        "CANARY_NOTE_SECRET",
    )];

    let first = StoryEvent::PanelObserved(Box::new(make_facts(
        "panel-1",
        "claude",
        "sess-1",
        "/example/CANARY_FOLDER_SECRET",
        Some(make_why("CANARY_WORDS_SECRET", "CANARY_NEWEST_SECRET", Some(lane))),
        1_000,
    )));
    handle_worker_event(path, 1, &slot, &mut state, &first);

    let work = make_work_event(
        "panel-1",
        "sess-1",
        Some(("canary-owner/canary-repo", 99, "feat/canary-branch-secret", 1_050)),
        Some(TokenTotals {
            input: 10,
            cache_write: 20,
            cache_read: 30,
            output: 40,
        }),
        1_100,
    );
    handle_worker_event(path, 1, &slot, &mut state, &work);
    let _ = slot.replace(vec![KnownPullRequest {
        repository: RepositoryName::parse("canary-owner/canary-repo").expect("repo"),
        number: 99,
        title: "CANARY_PR_TITLE_SECRET".to_owned(),
        branch: "feat/canary-branch-secret".to_owned(),
        state: StoryPullRequestState::Merged,
        created_ms: Some(1_020),
        updated_ms: Some(1_200),
        finished_ms: Some(1_200),
        present: PullRequestPresentFacts::default(),
    }]);
    handle_worker_event(path, 1, &slot, &mut state, &StoryEvent::PullRequestsUpdated);
    handle_worker_event(
        path,
        1,
        &slot,
        &mut state,
        &StoryEvent::PanelClosed {
            panel: "panel-1".to_owned(),
            ended_ms: 2_000,
        },
    );
    let second = StoryEvent::PanelObserved(Box::new(make_facts(
        "panel-2",
        "claude",
        "sess-2",
        "/example/board",
        Some(make_why("Second", "Second", None)),
        3_000,
    )));
    handle_worker_event(path, 1, &slot, &mut state, &second);
}

#[test]
fn no_story_text_appears_in_tracing_logs() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    fs::write(&path, b"corrupt-bytes").expect("corrupt");

    let canaries = [
        "CANARY_TITLE_SECRET",
        "CANARY_WORDS_SECRET",
        "CANARY_NEWEST_SECRET",
        "canary-slug-secret",
        "CANARY_FOLDER_SECRET",
        "CANARY_NEXT_SECRET",
        "CANARY_WAITS_SECRET",
        "CANARY_STEP_SECRET",
        "CANARY_NOTE_SECRET",
        "canary-owner/canary-repo",
        "CANARY_PR_TITLE_SECRET",
        "feat/canary-branch-secret",
    ];

    let events = capture_tracing(|| run_canary_story_events(&path));
    assert!(
        !events.is_empty(),
        "test must capture actual tracing events from the store"
    );
    for event in &events {
        for value in event.values() {
            for canary in canaries {
                assert!(
                    !value.contains(canary),
                    "story text canary {canary:?} leaked into tracing event: {event:?}"
                );
            }
        }
    }
}
