use std::fs;

use rusqlite::Connection;

use crate::agent_work::sync_why::{AgentLaneMark, AgentLaneState};

use super::super::{
    MAX_STORY_DETAIL_CHARS, MAX_STORY_STEP_CHARS, MAX_STORY_STEPS, MAX_STORY_TITLE_CHARS, MAX_STORY_WORDS_CHARS,
    SCHEMA_VERSION, STORY_ID_HEX_LEN, StoryState, StoryStore, StoryStoreError,
};
use super::{make_facts, make_lane, make_step, make_why};

#[test]
fn store_creates_private_wal_v1_database_with_random_32_hex_id() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    let mut store = StoryStore::open(&path).expect("open store");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(&path).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "stories.sqlite must have mode 0600");
    }

    let check = Connection::open(&path).expect("inspect sqlite");
    let user_version: i32 = check
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("user_version");
    let journal_mode: String = check
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .expect("journal_mode");
    assert_eq!(user_version, SCHEMA_VERSION);
    assert!(journal_mode.eq_ignore_ascii_case("wal"));

    let lane = make_lane("board-fix", AgentLaneState::Working, "Fix example/board");
    let facts = make_facts(
        "panel-1",
        "claude",
        "sess-1",
        "/example/board",
        Some(make_why("Fix example/board", "Fix example/board", Some(lane))),
        1_000,
    );
    assert!(store.record_panel_observed(&facts).expect("record"));

    let recent = store.recent(10).expect("recent");
    assert_eq!(recent.len(), 1);
    let id = &recent[0].id;
    assert_eq!(id.len(), STORY_ID_HEX_LEN);
    assert!(
        id.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
        "story id must be 32 lowercase hex chars: {id}"
    );
}

#[test]
fn bounds_cut_text_at_character_boundaries_and_set_cut_flags() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    let mut store = StoryStore::open(&path).expect("open");

    let long_title = "ø".repeat(MAX_STORY_TITLE_CHARS + 50);
    let long_words = "å".repeat(MAX_STORY_WORDS_CHARS + 100);
    let long_newest = "æ".repeat(MAX_STORY_WORDS_CHARS + 25);
    let long_next = "n".repeat(MAX_STORY_DETAIL_CHARS + 75);
    let long_waits = "w".repeat(MAX_STORY_DETAIL_CHARS + 80);
    let mut lane = make_lane("bounded", AgentLaneState::NeedsYou, &long_title);
    lane.next = long_next;
    lane.waits = long_waits;
    lane.steps = (0..(MAX_STORY_STEPS + 5))
        .map(|idx| {
            make_step(
                &format!("step-{idx}-{}", "x".repeat(MAX_STORY_STEP_CHARS + 30)),
                AgentLaneMark::Working,
                &"y".repeat(MAX_STORY_STEP_CHARS + 30),
            )
        })
        .collect();

    let facts = make_facts(
        "panel-1",
        "claude",
        "sess-1",
        "/example/board",
        Some(make_why(&long_words, &long_newest, Some(lane))),
        1_000,
    );
    assert!(store.record_panel_observed(&facts).expect("record"));

    let rows = store.recent(10).expect("recent");
    assert_eq!(rows.len(), 1);
    let item = &rows[0];
    assert_eq!(item.title.chars().count(), MAX_STORY_TITLE_CHARS);
    assert_eq!(item.words.chars().count(), MAX_STORY_WORDS_CHARS);
    assert_eq!(item.newest_words.chars().count(), MAX_STORY_WORDS_CHARS);
    assert!(item.words_cut);
    assert!(item.newest_words_cut);
    assert_eq!(item.plan.len(), MAX_STORY_STEPS);
    for step in &item.plan {
        assert_eq!(step.text.chars().count(), MAX_STORY_STEP_CHARS);
        assert_eq!(
            step.note.as_deref().map(|n| n.chars().count()),
            Some(MAX_STORY_STEP_CHARS)
        );
    }
    assert_eq!(
        item.next.as_deref().map(|n| n.chars().count()),
        Some(MAX_STORY_DETAIL_CHARS)
    );
    assert_eq!(
        item.waits.as_deref().map(|w| w.chars().count()),
        Some(MAX_STORY_DETAIL_CHARS)
    );

    // A short ask sets cut flags to false.
    let short_facts = make_facts(
        "panel-2",
        "claude",
        "sess-2",
        "/example/board",
        Some(make_why("Short ask", "Short ask", None)),
        2_000,
    );
    assert!(store.record_panel_observed(&short_facts).expect("record short"));
    let recent = store.recent(10).expect("recent");
    assert!(!recent[0].words_cut);
    assert!(!recent[0].newest_words_cut);
}

#[test]
fn newer_schema_version_is_never_opened_for_writing_or_deleted() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    let future_version = SCHEMA_VERSION + 1;
    {
        let conn = Connection::open(&path).expect("create future db");
        conn.execute_batch(&format!(
            "CREATE TABLE future_stories (id TEXT PRIMARY KEY) STRICT;
             INSERT INTO future_stories (id) VALUES ('keep-me');
             PRAGMA user_version = {future_version};"
        ))
        .expect("init future version");
    }
    let before_bytes = fs::read(&path).expect("read before");

    let Err(err) = StoryStore::open(&path) else {
        panic!("opening a newer schema store must fail");
    };
    assert!(matches!(
        err,
        StoryStoreError::NewerSchemaVersion {
            found,
            supported: SCHEMA_VERSION
        } if found == future_version
    ));
    assert!(path.exists(), "newer database must never be deleted");
    assert_eq!(fs::read(&path).expect("read after"), before_bytes);
    assert!(
        !temp.path().join("stories.sqlite-wal").exists(),
        "newer database must not be opened for writing"
    );
}

#[test]
fn damaged_file_is_moved_aside_once_and_replaced_by_empty_store() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    let garbage = b"not a valid sqlite database file at all";
    fs::write(&path, garbage).expect("write garbage");

    let mut store = StoryStore::open(&path).expect("recover from damaged file");
    assert!(store.recent(10).expect("empty recent").is_empty());

    let damaged_files: Vec<_> = fs::read_dir(temp.path())
        .expect("read_dir")
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with("stories.sqlite.damaged-"))
        })
        .collect();
    assert_eq!(damaged_files.len(), 1, "expected exactly one damaged backup");
    assert_eq!(fs::read(damaged_files[0].path()).expect("read backup"), garbage);

    // Suffix after "stories.sqlite.damaged-" must be unix seconds (all digits).
    let backup_name = damaged_files[0].file_name();
    let suffix = backup_name
        .to_str()
        .and_then(|name| name.strip_prefix("stories.sqlite.damaged-"))
        .expect("damaged suffix");
    assert!(
        !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()),
        "expected unix seconds suffix, got {suffix:?}"
    );

    // New empty store works normally.
    let facts = make_facts(
        "panel-1",
        "claude",
        "sess-1",
        "/example/board",
        Some(make_why("Fresh ask", "Fresh ask", None)),
        1_000,
    );
    assert!(store.record_panel_observed(&facts).expect("record"));
    assert_eq!(store.recent(10).expect("recent").len(), 1);
}

#[test]
fn eviction_drops_oldest_finished_then_oldest_without_live_session_and_keeps_live_stories() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    let mut store = StoryStore::open_with_max_stories(&path, 3).expect("open");

    // 1. Oldest unfinished story, no live session (updated_ms = 100).
    let unfinished_old = make_facts(
        "p-unf-old",
        "claude",
        "s-1",
        "/example/board",
        Some(make_why(
            "Old unfinished",
            "Old unfinished",
            Some(make_lane("unf-old", AgentLaneState::Working, "Old unfinished")),
        )),
        100,
    );
    assert!(store.record_panel_observed(&unfinished_old).expect("insert"));
    assert!(store.record_panel_closed("p-unf-old", 150).expect("close"));

    // 2. Finished story, no live session (finished_ms = 200).
    let finished_old = make_facts(
        "p-fin-old",
        "claude",
        "s-2",
        "/example/board",
        Some(make_why(
            "Old finished",
            "Old finished",
            Some(make_lane("fin-old", AgentLaneState::Done, "Old finished")),
        )),
        200,
    );
    assert!(store.record_panel_observed(&finished_old).expect("insert"));
    assert!(store.record_panel_closed("p-fin-old", 250).expect("close"));

    // 3. Live finished story (even older finished_ms = 50, but session is LIVE -> never evicted).
    let live_finished = make_facts(
        "p-live",
        "claude",
        "s-3",
        "/example/board",
        Some(make_why(
            "Live finished",
            "Live finished",
            Some(make_lane("live-fin", AgentLaneState::Done, "Live finished")),
        )),
        50,
    );
    assert!(store.record_panel_observed(&live_finished).expect("insert"));

    // 4. Fourth story (live) pushes total to 4 (> cap 3):
    //    `fin-old` (finished, no live session) must go BEFORE `unf-old` (older, unfinished).
    let live_new = make_facts(
        "p-live-2",
        "claude",
        "s-4",
        "/example/board",
        Some(make_why(
            "Live new",
            "Live new",
            Some(make_lane("live-new", AgentLaneState::Working, "Live new")),
        )),
        300,
    );
    assert!(store.record_panel_observed(&live_new).expect("insert"));

    let slugs: Vec<Option<String>> = store.recent(10).expect("recent").into_iter().map(|s| s.slug).collect();
    assert_eq!(slugs.len(), 3);
    assert!(
        !slugs.contains(&Some("fin-old".to_owned())),
        "finished story goes first"
    );
    assert!(slugs.contains(&Some("unf-old".to_owned())), "unfinished stays second");
    assert!(slugs.contains(&Some("live-fin".to_owned())), "live story never goes");

    // 5. Fifth story (live) pushes total to 4 (> cap 3):
    //    Now `unf-old` (oldest without live session) must go.
    let live_third = make_facts(
        "p-live-3",
        "claude",
        "s-5",
        "/example/board",
        Some(make_why(
            "Live third",
            "Live third",
            Some(make_lane("live-third", AgentLaneState::Working, "Live third")),
        )),
        400,
    );
    assert!(store.record_panel_observed(&live_third).expect("insert"));

    let slugs: Vec<Option<String>> = store.recent(10).expect("recent").into_iter().map(|s| s.slug).collect();
    assert_eq!(slugs.len(), 3);
    assert!(!slugs.contains(&Some("unf-old".to_owned())));

    // 6. Sixth story (live): all 4 stories now have live sessions -> none evicted!
    let live_fourth = make_facts(
        "p-live-4",
        "claude",
        "s-6",
        "/example/board",
        Some(make_why(
            "Live fourth",
            "Live fourth",
            Some(make_lane("live-fourth", AgentLaneState::Working, "Live fourth")),
        )),
        500,
    );
    assert!(store.record_panel_observed(&live_fourth).expect("insert"));
    assert_eq!(
        store.recent(10).expect("recent").len(),
        4,
        "a story with a live session never goes"
    );
}

#[test]
fn equal_events_write_nothing() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    let mut store = StoryStore::open(&path).expect("open");

    let lane = make_lane("steady", AgentLaneState::Working, "Steady task");
    let first = make_facts(
        "panel-1",
        "claude",
        "sess-1",
        "/example/board",
        Some(make_why("Do the thing", "Do the thing", Some(lane.clone()))),
        1_000,
    );
    let second = make_facts(
        "panel-1",
        "claude",
        "sess-1",
        "/example/board",
        Some(make_why("Do the thing", "Do the thing", Some(lane))),
        2_000,
    );

    assert!(store.record_panel_observed(&first).expect("first write"));
    assert_eq!(store.write_count(), 1);

    assert!(!store.record_panel_observed(&second).expect("equal event"));
    assert_eq!(store.write_count(), 1, "two equal events must write nothing");

    let recent = store.recent(10).expect("recent");
    assert_eq!(recent[0].updated_ms, 1_000, "updated_ms stays unchanged");
}

#[test]
fn story_survives_closed_panel_and_new_start_of_store() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");

    {
        let mut store = StoryStore::open(&path).expect("open 1");
        let mut lane = make_lane("persist", AgentLaneState::Working, "Persist story");
        lane.steps = vec![make_step("Save", AgentLaneMark::Done, "")];
        let f1 = make_facts(
            "panel-1",
            "claude",
            "sess-1",
            "/example/board",
            Some(make_why("Keep this after close", "Keep this after close", Some(lane))),
            1_000,
        );
        assert!(store.record_panel_observed(&f1).expect("record"));

        // Panel clears session and continues the same slug.
        let lane_done = make_lane("persist", AgentLaneState::Done, "Persist story");
        let f2 = make_facts(
            "panel-1",
            "claude",
            "sess-2",
            "/example/board",
            Some(make_why("Keep this after close", "Finish it", Some(lane_done))),
            2_000,
        );
        assert!(store.record_panel_observed(&f2).expect("resume"));
        assert!(store.record_panel_closed("panel-1", 3_000).expect("close panel"));
    }

    // Reopen fresh store instance.
    let reopened = StoryStore::open(&path).expect("open 2");
    let stories = reopened.recent(10).expect("recent");
    assert_eq!(stories.len(), 1);
    let story = &stories[0];
    assert_eq!(story.slug.as_deref(), Some("persist"));
    assert_eq!(story.title, "Persist story");
    assert_eq!(story.words, "Keep this after close");
    assert_eq!(story.newest_words, "Finish it");
    assert_eq!(story.state, StoryState::Done);
    assert_eq!(story.finished_ms, Some(2_000));
    assert_eq!(story.sessions.len(), 2);
    assert_eq!(story.sessions[0].session_id, "sess-1");
    assert_eq!(story.sessions[0].ended_ms, Some(2_000));
    assert_eq!(story.sessions[1].session_id, "sess-2");
    assert_eq!(story.sessions[1].ended_ms, Some(3_000));
}

#[test]
fn empty_session_id_writes_nothing() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    let mut store = StoryStore::open(&path).expect("open");

    let lane = make_lane("alpha", AgentLaneState::Working, "Build alpha");
    for session_id in ["", "   "] {
        let facts = make_facts(
            "panel-1",
            "claude",
            session_id,
            "/example/board",
            Some(make_why("Fix example/board", "Fix example/board", Some(lane.clone()))),
            1_000,
        );
        assert!(!store.record_panel_observed(&facts).expect("record"));
    }
    assert_eq!(store.write_count(), 0);
    assert!(store.recent(10).expect("recent").is_empty());
}

#[test]
fn open_ends_stale_live_sessions_and_reopening_keeps_story_order() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");

    // Simulate a process that stops without a normal exit while two panels are live.
    {
        let mut store = StoryStore::open_with_max_stories(&path, 2).expect("open 1");
        let alpha = make_facts(
            "p-keep",
            "claude",
            "sess-1",
            "/example/board",
            Some(make_why(
                "Keep panel ask",
                "Keep panel ask",
                Some(make_lane("alpha", AgentLaneState::Working, "Alpha")),
            )),
            1_000,
        );
        let beta = make_facts(
            "p-gone",
            "claude",
            "sess-2",
            "/example/board",
            Some(make_why(
                "Gone panel ask",
                "Gone panel ask",
                Some(make_lane("beta", AgentLaneState::Working, "Beta")),
            )),
            2_000,
        );
        assert!(store.record_panel_observed(&alpha).expect("insert alpha"));
        assert!(store.record_panel_observed(&beta).expect("insert beta"));
    }

    // Reopening ends every previously live session row with ended_ms = last_ms
    // without touching story text or timestamps.
    let mut reopened = StoryStore::open_with_max_stories(&path, 2).expect("open 2");
    let after_open = reopened.recent(10).expect("recent after open");
    let order_after_open: Vec<Option<&str>> = after_open.iter().map(|s| s.slug.as_deref()).collect();
    assert_eq!(order_after_open, vec![Some("beta"), Some("alpha")]);
    assert_eq!(after_open[0].updated_ms, 2_000);
    assert_eq!(after_open[0].sessions[0].ended_ms, Some(2_000));
    assert_eq!(after_open[1].updated_ms, 1_000);
    assert_eq!(after_open[1].sessions[0].ended_ms, Some(1_000));

    // Observing the surviving panel reopens its row without changing story text or updated_ms.
    let alpha_again = make_facts(
        "p-keep",
        "claude",
        "sess-1",
        "/example/board",
        Some(make_why(
            "Keep panel ask",
            "Keep panel ask",
            Some(make_lane("alpha", AgentLaneState::Working, "Alpha")),
        )),
        5_000,
    );
    assert!(reopened.record_panel_observed(&alpha_again).expect("reopen row"));
    let after_reopen = reopened.recent(10).expect("recent after reopen");
    let order_after_reopen: Vec<Option<&str>> = after_reopen.iter().map(|s| s.slug.as_deref()).collect();
    assert_eq!(
        order_after_reopen,
        vec![Some("beta"), Some("alpha")],
        "reopening a live row must not change recent order"
    );
    assert_eq!(after_reopen[1].title, "Alpha");
    assert_eq!(after_reopen[1].words, "Keep panel ask");
    assert_eq!(after_reopen[1].created_ms, 1_000);
    assert_eq!(after_reopen[1].updated_ms, 1_000);
    assert_eq!(after_reopen[1].sessions[0].ended_ms, None);
    assert_eq!(after_reopen[1].sessions[0].last_ms, 5_000);

    // Adding a third live story evicts the gone panel's story because its stale row ended on open.
    let gamma = make_facts(
        "p-new",
        "claude",
        "sess-3",
        "/example/board",
        Some(make_why(
            "New panel ask",
            "New panel ask",
            Some(make_lane("gamma", AgentLaneState::Working, "Gamma")),
        )),
        6_000,
    );
    assert!(reopened.record_panel_observed(&gamma).expect("insert gamma"));
    let slugs: Vec<Option<String>> = reopened
        .recent(10)
        .expect("recent")
        .into_iter()
        .map(|s| s.slug)
        .collect();
    assert_eq!(slugs, vec![Some("gamma".to_owned()), Some("alpha".to_owned())]);
}

fn observe_lane(
    store: &mut StoryStore,
    panel: &str,
    session_id: &str,
    slug: &str,
    state: AgentLaneState,
    now_ms: i64,
) -> bool {
    let ask = format!("{slug} ask");
    let lane = make_lane(slug, state, slug);
    let facts = make_facts(
        panel,
        "claude",
        session_id,
        "/example/board",
        Some(make_why(&ask, &ask, Some(lane))),
        now_ms,
    );
    store.record_panel_observed(&facts).expect("record panel")
}

#[test]
fn session_lifecycle_alone_does_not_change_updated_ms_or_recent_order() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    let mut store = StoryStore::open(&path).expect("open");

    assert!(observe_lane(
        &mut store,
        "p-a",
        "sess-a1",
        "alpha",
        AgentLaneState::Working,
        1_000
    ));
    assert!(observe_lane(
        &mut store,
        "p-b",
        "sess-b1",
        "beta",
        AgentLaneState::Working,
        2_000
    ));

    // Rule 5: new session row with identical content must not change updated_ms.
    assert!(observe_lane(
        &mut store,
        "p-a",
        "sess-a2",
        "alpha",
        AgentLaneState::Working,
        3_000
    ));
    let after_new_session = store.recent(10).expect("recent");
    assert_eq!(after_new_session[0].slug.as_deref(), Some("beta"));
    assert_eq!(after_new_session[1].slug.as_deref(), Some("alpha"));
    assert_eq!(after_new_session[1].updated_ms, 1_000);
    assert_eq!(after_new_session[1].sessions.len(), 2);
    assert_eq!(after_new_session[1].sessions[0].ended_ms, Some(3_000));
    assert_eq!(after_new_session[1].sessions[1].ended_ms, None);
    assert_eq!(after_new_session[1].sessions[1].last_ms, 3_000);

    // Ending, reopening, and closing must not change updated_ms.
    assert!(
        store
            .record_session_ended("p-a", "claude", "sess-a2", 4_000)
            .expect("end sess-a2")
    );
    assert!(observe_lane(
        &mut store,
        "p-a",
        "sess-a2",
        "alpha",
        AgentLaneState::Working,
        5_000
    ));
    let after_reopen = store.recent(10).expect("recent");
    assert_eq!(after_reopen[0].slug.as_deref(), Some("beta"));
    assert_eq!(after_reopen[1].updated_ms, 1_000);
    assert_eq!(after_reopen[1].sessions[1].ended_ms, None);
    assert_eq!(after_reopen[1].sessions[1].last_ms, 5_000);

    assert!(store.record_panel_closed("p-a", 6_000).expect("close p-a"));
    let after_close = store.recent(10).expect("recent");
    assert_eq!(after_close[0].slug.as_deref(), Some("beta"));
    assert_eq!(after_close[1].updated_ms, 1_000);

    // Changing actual story content advances updated_ms and moves alpha to the top.
    assert!(observe_lane(
        &mut store,
        "p-a",
        "sess-a2",
        "alpha",
        AgentLaneState::Done,
        7_000
    ));
    let after_content_change = store.recent(10).expect("recent");
    assert_eq!(after_content_change[0].slug.as_deref(), Some("alpha"));
    assert_eq!(after_content_change[0].updated_ms, 7_000);
}

#[test]
fn slug_change_ends_earlier_story_row_and_returning_reopens_it() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    let mut store = StoryStore::open_with_max_stories(&path, 2).expect("open");

    let alpha_lane = make_lane("alpha", AgentLaneState::Working, "Alpha");
    let beta_lane = make_lane("beta", AgentLaneState::Working, "Beta");
    let gamma_lane = make_lane("gamma", AgentLaneState::Working, "Gamma");

    // Start alpha in sess-1.
    assert!(
        store
            .record_panel_observed(&make_facts(
                "p-1",
                "claude",
                "sess-1",
                "/example/board",
                Some(make_why("Ask alpha", "Ask alpha", Some(alpha_lane.clone()))),
                1_000,
            ))
            .expect("alpha")
    );

    // Switch to beta in the same session (rule 4): alpha's row ends at 2_000, beta is live.
    assert!(
        store
            .record_panel_observed(&make_facts(
                "p-1",
                "claude",
                "sess-1",
                "/example/board",
                Some(make_why("Ask alpha", "Ask beta", Some(beta_lane))),
                2_000,
            ))
            .expect("beta")
    );
    let after_beta = store.recent(10).expect("recent");
    assert_eq!(after_beta[0].slug.as_deref(), Some("beta"));
    assert_eq!(after_beta[0].sessions[0].ended_ms, None);
    assert_eq!(after_beta[1].slug.as_deref(), Some("alpha"));
    assert_eq!(after_beta[1].updated_ms, 1_000);
    assert_eq!(after_beta[1].sessions[0].ended_ms, Some(2_000));

    // Return to alpha in the same session (rule 3): alpha reopens without changing updated_ms,
    // and beta's row ends at 3_000.
    assert!(
        store
            .record_panel_observed(&make_facts(
                "p-1",
                "claude",
                "sess-1",
                "/example/board",
                Some(make_why("Ask alpha", "Ask alpha", Some(alpha_lane))),
                3_000,
            ))
            .expect("return to alpha")
    );
    let after_return = store.recent(10).expect("recent");
    assert_eq!(after_return[0].slug.as_deref(), Some("beta"));
    assert_eq!(after_return[0].updated_ms, 2_000);
    assert_eq!(after_return[0].sessions[0].ended_ms, Some(3_000));
    assert_eq!(after_return[1].slug.as_deref(), Some("alpha"));
    assert_eq!(after_return[1].updated_ms, 1_000);
    assert_eq!(after_return[1].sessions[0].ended_ms, None);
    assert_eq!(after_return[1].sessions[0].last_ms, 3_000);

    // Switch to gamma (cap = 2): alpha's row ends at 4_000 so oldest ended story (alpha) evicts.
    assert!(
        store
            .record_panel_observed(&make_facts(
                "p-1",
                "claude",
                "sess-1",
                "/example/board",
                Some(make_why("Ask alpha", "Ask gamma", Some(gamma_lane))),
                4_000,
            ))
            .expect("gamma")
    );
    let after_gamma: Vec<Option<String>> = store.recent(10).expect("recent").into_iter().map(|s| s.slug).collect();
    assert_eq!(after_gamma, vec![Some("gamma".to_owned()), Some("beta".to_owned())]);
}

/// After a clear, the ask of the new session comes first and the agent names its lane later in the turn.
#[test]
fn an_ask_before_the_lane_of_a_new_session_leaves_one_story() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("stories.sqlite");
    let mut store = StoryStore::open(&path).expect("open");
    let observe = |store: &mut StoryStore, panel: &str, session: &str, ask: &str, slug: Option<&str>, now_ms: i64| {
        let lane = slug.map(|slug| make_lane(slug, AgentLaneState::Working, "Build alpha"));
        let facts = make_facts(
            panel,
            "claude",
            session,
            "/example/board",
            Some(make_why(ask, ask, lane)),
            now_ms,
        );
        store.record_panel_observed(&facts).expect("record")
    };

    observe(&mut store, "panel-1", "sess-1", "First ask", Some("alpha"), 1_000);
    observe(&mut store, "panel-2", "sess-9", "Ask of another panel", None, 1_500);
    observe(&mut store, "panel-1", "sess-2", "Ask after the clear", None, 5_000);
    assert_eq!(store.recent(10).expect("recent").len(), 3, "the lane is not known yet");

    assert!(observe(
        &mut store,
        "panel-1",
        "sess-2",
        "Ask after the clear",
        Some("alpha"),
        9_000
    ));

    let stories = store.recent(10).expect("recent");
    assert_eq!(stories.len(), 2, "the early story went into the continued story");
    let alpha = stories
        .iter()
        .find(|story| story.slug.as_deref() == Some("alpha"))
        .expect("alpha");
    assert_eq!(alpha.words, "First ask");
    assert_eq!(alpha.newest_words, "Ask after the clear");
    let mut rows: Vec<(&str, i64, Option<i64>)> = alpha
        .sessions
        .iter()
        .map(|row| (row.session_id.as_str(), row.first_ms, row.ended_ms))
        .collect();
    rows.sort_unstable();
    assert_eq!(
        rows,
        vec![("sess-1", 1_000, Some(9_000)), ("sess-2", 5_000, None)],
        "the new session keeps the time of its ask"
    );
    assert!(stories.iter().any(|story| story.words == "Ask of another panel"));

    assert!(!observe(
        &mut store,
        "panel-1",
        "sess-2",
        "Ask after the clear",
        Some("alpha"),
        10_000
    ));
}
