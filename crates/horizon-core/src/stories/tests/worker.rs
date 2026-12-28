use std::collections::BTreeMap;
use std::fs;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

use crate::agent_work::sync_why::{AgentLaneMark, AgentLaneState};
use crate::{BackgroundWork, WorkSource};

use super::super::worker::{WorkerStore, handle_event};
use super::super::{STORY_EXIT_FLUSH_TIMEOUT, StoryEvent, StoryRecorder, StoryStore};
use super::{make_facts, make_lane, make_step, make_why};

fn capture_tracing<F: FnOnce()>(f: F) -> Vec<BTreeMap<String, String>> {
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
        let conn = Connection::open(&path).expect("create v2");
        conn.execute_batch("PRAGMA user_version = 9;").expect("set v9");
    }
    let before = fs::read(&path).expect("before");

    let events = capture_tracing(|| {
        let mut store = WorkerStore::Unopened;
        let mut write_error_logged = false;
        for idx in 0..5 {
            let facts = make_facts(
                "panel-1",
                "claude",
                "sess-1",
                "/example/board",
                Some(make_why("Ask", &format!("Ask {idx}"), None)),
                1_000 + idx,
            );
            handle_event(
                &path,
                100,
                &mut store,
                &mut write_error_logged,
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

#[test]
fn no_story_text_appears_in_tracing_logs() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    // Write damaged bytes first so the recovery warning runs under tracing capture too.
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
    ];

    let events = capture_tracing(|| {
        let mut store = WorkerStore::Unopened;
        let mut write_error_logged = false;
        let mut lane = make_lane("canary-slug-secret", AgentLaneState::NeedsYou, "CANARY_TITLE_SECRET");
        lane.next = "CANARY_NEXT_SECRET".to_owned();
        lane.waits = "CANARY_WAITS_SECRET".to_owned();
        lane.steps = vec![make_step(
            "CANARY_STEP_SECRET",
            AgentLaneMark::Waits,
            "CANARY_NOTE_SECRET",
        )];

        let facts = make_facts(
            "panel-1",
            "claude",
            "sess-1",
            "/example/CANARY_FOLDER_SECRET",
            Some(make_why("CANARY_WORDS_SECRET", "CANARY_NEWEST_SECRET", Some(lane))),
            1_000,
        );
        handle_event(
            &path,
            1,
            &mut store,
            &mut write_error_logged,
            &StoryEvent::PanelObserved(Box::new(facts)),
        );
        handle_event(
            &path,
            1,
            &mut store,
            &mut write_error_logged,
            &StoryEvent::PanelClosed {
                panel: "panel-1".to_owned(),
                ended_ms: 2_000,
            },
        );
        // Trigger eviction of the first story too.
        let second = make_facts(
            "panel-2",
            "claude",
            "sess-2",
            "/example/board",
            Some(make_why("Second", "Second", None)),
            3_000,
        );
        handle_event(
            &path,
            1,
            &mut store,
            &mut write_error_logged,
            &StoryEvent::PanelObserved(Box::new(second)),
        );
    });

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
