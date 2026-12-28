use std::path::PathBuf;

use horizon_conversation::parse_show_line;
use horizon_sync_protocol::{StoryPieceKind as ProtoStoryPieceKind, StoryState as ProtoStoryState};

use crate::agent_work::sync_why::{AgentLaneMark, AgentLaneState};
use crate::agent_work::{PullRequestSource, RepositoryName, SessionPullRequests, SessionShows};

use super::super::{
    KnownPullRequest, MAX_STORY_SHOWS, MediaPresence, PullRequestPresentFacts, SessionWorkFacts, Story,
    StoryFilmSource, StoryPieceKind, StoryPullRequestState, StoryShowKind, StoryStore, build_story_snapshot,
};
use super::{make_facts, make_lane, make_step, make_why};

fn story_by_slug(store: &StoryStore, slug: &str) -> Story {
    store
        .recent(100)
        .expect("recent")
        .into_iter()
        .find(|s| s.slug.as_deref() == Some(slug))
        .unwrap_or_else(|| panic!("missing story {slug}"))
}

fn work_with_shows(
    panel: &str,
    session_id: &str,
    folder: &str,
    lines: &[(&str, Option<i64>)],
    prs: SessionPullRequests,
    now_ms: i64,
) -> SessionWorkFacts {
    let mut shows = SessionShows::default();
    for &(raw, ts) in lines {
        let parsed = parse_show_line(raw).unwrap_or_else(|| panic!("invalid show fixture: {raw}"));
        shows.record(parsed, ts);
    }
    SessionWorkFacts {
        panel: panel.to_owned(),
        agent: "claude".to_owned(),
        session_id: session_id.to_owned(),
        folder: folder.to_owned(),
        pull_requests: prs,
        shows,
        tokens: None,
        tokens_complete: false,
        now_ms,
    }
}

#[test]
fn shows_ignore_wrong_slug_join_four_ways_wait_for_step_and_replace_by_title() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    let mut store = StoryStore::open(&path).expect("open");

    // Create a story with 3 plan steps: step 1 Done, step 2 Done, step 3 open (finishes later).
    let mut lane = make_lane("board-demo", AgentLaneState::Working, "Board demo");
    lane.steps = vec![
        make_step("Record login", AgentLaneMark::Done, ""),
        make_step("Faster search", AgentLaneMark::Done, ""),
        make_step("Build preview", AgentLaneMark::None, ""),
    ];
    assert!(
        store
            .record_panel_observed(&make_facts(
                "panel-1",
                "claude",
                "sess-1",
                "/example/board",
                Some(make_why("Build demo", "Build demo", Some(lane.clone()))),
                1_000,
            ))
            .expect("create story")
    );

    // Attach a merged PR #12 (no working step -> gets its own PullRequest piece).
    let mut prs = SessionPullRequests::default();
    prs.record(
        RepositoryName::parse("example/board"),
        12,
        Some("feat/cards"),
        Some(1_050),
        PullRequestSource::Opened,
    );
    let known = [KnownPullRequest {
        repository: RepositoryName::parse("example/board").expect("repo"),
        number: 12,
        title: "Card gallery".to_owned(),
        branch: "feat/cards".to_owned(),
        state: StoryPullRequestState::Merged,
        created_ms: Some(1_000),
        updated_ms: Some(1_100),
        finished_ms: Some(1_100),
        present: PullRequestPresentFacts {
            has_picture: true,
            has_film: MediaPresence::Yes,
            ..PullRequestPresentFacts::default()
        },
    }];

    // Send show lines covering wrong slug, the four join ways, and a waiting step.
    let work = work_with_shows(
        "panel-1",
        "sess-1",
        "/example/session-dir",
        &[
            ("[show other-slug] Ignored | pictures", Some(1_150)),
            (
                "[show board-demo] Login clip | film: clips/login.mp4 | says: Opens in one tap. | step: 1",
                Some(1_200),
            ),
            (
                "[show board-demo]   FASTER   SEARCH  | number: 140 -> 28 ms | says: Five times faster.",
                Some(1_250),
            ),
            (
                "[show board-demo] Card gallery | pictures | says: Light and dark theme. | pr: #12",
                Some(1_300),
            ),
            (
                "[show board-demo] Export choice | question: Should CSV keep empty columns?",
                Some(1_350),
            ),
            (
                "[show board-demo] Local preview | try: http://localhost:5173/demo | says: Open locally. | step: 3",
                Some(1_400),
            ),
        ],
        prs.clone(),
        1_500,
    );
    assert!(
        store
            .record_session_work_with_context(&work, &known, &[], None)
            .expect("record shows")
    );

    let st = story_by_slug(&store, "board-demo");
    assert_eq!(st.shows.len(), 5, "wrong slug must be ignored");
    assert!(st.shows.iter().all(|s| s.folder == "/example/session-dir"));
    assert_eq!(st.pieces.len(), 4);
    assert_eq!(
        st.pieces.iter().filter(|p| p.kind == StoryPieceKind::Show).count(),
        1,
        "only standalone show creates a show piece; step 3 waits"
    );

    // Repeating the exact same SessionWorkFacts writes nothing.
    let writes_before = store.write_count();
    assert!(
        !store
            .record_session_work_with_context(&work, &known, &[], None)
            .expect("idempotent")
    );
    assert_eq!(store.write_count(), writes_before);

    assert_initial_four_way_snapshot(&st, &known);
    assert_later_step_join_and_replace(&mut store, &mut lane, prs, &known);
}

fn assert_initial_four_way_snapshot(st: &Story, known: &[KnownPullRequest]) {
    let snap = build_story_snapshot(std::slice::from_ref(st), &[], known, 1);
    let row = &snap.rows[0];
    assert_eq!(
        row.state(),
        ProtoStoryState::Working,
        "question show line must not change story state"
    );
    assert_eq!(row.pieces.len(), 4);

    // Step 1 piece: keeps step title and time, gets FILM + sentence + ShowFile source.
    let p_login = row.pieces.iter().find(|p| p.title == "Record login").expect("step 1");
    assert_eq!(p_login.kind(), ProtoStoryPieceKind::Film);
    assert_eq!(p_login.finished_ms, 1_000, "step stays owner of time");
    assert_eq!(p_login.sentence, "Opens in one tap.");
    let film_key = p_login.film.as_ref().expect("film ref").key.clone();
    assert!(!film_key.contains("clips/login.mp4"));
    assert_eq!(
        snap.film_sources.get(&film_key),
        Some(&StoryFilmSource::ShowFile {
            session_folder: PathBuf::from("/example/session-dir"),
            path: PathBuf::from("clips/login.mp4"),
        })
    );

    // Step 2 piece: matched by normalized title -> NUMBER.
    let p_search = row.pieces.iter().find(|p| p.title == "Faster search").expect("step 2");
    assert_eq!(p_search.kind(), ProtoStoryPieceKind::Number);
    assert_eq!(p_search.sentence, "Five times faster.");
    let num = p_search.number.as_ref().expect("number");
    assert_eq!(
        (num.before.as_str(), num.after.as_str(), num.unit.as_str()),
        ("140", "28", "ms")
    );

    // PR #12 piece: matched by `pr: #12` -> PICTURES (agent chose pictures over PR film).
    let p_pr = row.pieces.iter().find(|p| p.title == "Card gallery").expect("pr piece");
    assert_eq!(p_pr.kind(), ProtoStoryPieceKind::Pictures);
    assert_eq!(p_pr.sentence, "Light and dark theme.");
    assert!(p_pr.film.is_none());

    // Standalone question show piece: QUESTION with sentence = question, time = shown_ms.
    let p_q = row
        .pieces
        .iter()
        .find(|p| p.title == "Export choice")
        .expect("show piece");
    assert_eq!(p_q.kind(), ProtoStoryPieceKind::Question);
    assert_eq!(p_q.sentence, "Should CSV keep empty columns?");
    assert_eq!(p_q.finished_ms, 1_350);
}

fn assert_later_step_join_and_replace(
    store: &mut StoryStore,
    lane: &mut crate::agent_work::sync_why::AgentLane,
    prs: SessionPullRequests,
    known: &[KnownPullRequest],
) {
    // Now step 3 finishes later: the waiting `try:` show automatically joins step 3.
    lane.steps[2].mark = AgentLaneMark::Done as i32;
    assert!(
        store
            .record_panel_observed(&make_facts(
                "panel-1",
                "claude",
                "sess-1",
                "/example/board",
                Some(make_why("Build demo", "Build demo", Some(lane.clone()))),
                2_000,
            ))
            .expect("step 3 done")
    );
    let st_after = story_by_slug(store, "board-demo");
    assert_eq!(st_after.pieces.len(), 5);
    let snap_after = build_story_snapshot(&[st_after], &[], known, 2);
    let p_try = snap_after.rows[0]
        .pieces
        .iter()
        .find(|p| p.title == "Build preview")
        .expect("step 3 joined");
    assert_eq!(p_try.kind(), ProtoStoryPieceKind::Try);
    assert_eq!(p_try.sentence, "Open locally.");
    assert_eq!(p_try.try_address, "http://localhost:5173/demo");
    assert_eq!(p_try.finished_ms, 2_000, "step stays owner of time");

    // A second show line with the same normalized title replaces the first one.
    let replaced_work = work_with_shows(
        "panel-1",
        "sess-1",
        "/example/session-dir",
        &[(
            "[show board-demo] login   clip | film: clips/login-v2.mp4 | says: Faster v2. | step: 1",
            Some(2_500),
        )],
        prs,
        2_500,
    );
    assert!(
        store
            .record_session_work_with_context(&replaced_work, known, &[], None)
            .expect("replace show")
    );
    let st_replaced = story_by_slug(store, "board-demo");
    assert_eq!(st_replaced.shows.len(), 5, "replacement keeps one row per show_key");
    let login_show = st_replaced
        .shows
        .iter()
        .find(|s| s.show_key == "login clip")
        .expect("login show");
    assert_eq!(login_show.kind, StoryShowKind::Film);
    assert_eq!(login_show.value, "clips/login-v2.mp4");
    assert_eq!(login_show.sentence, "Faster v2.");
}

#[test]
fn show_film_wins_over_pr_film_and_registers_pr_fallback() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    let mut store = StoryStore::open(&path).expect("open");

    let mut lane = make_lane("film-pref", AgentLaneState::Working, "Film preference");
    lane.steps = vec![make_step("Ship clip", AgentLaneMark::Working, "")];
    assert!(
        store
            .record_panel_observed(&make_facts(
                "panel-1",
                "claude",
                "sess-1",
                "/example/board",
                Some(make_why("Ship clip", "Ship clip", Some(lane.clone()))),
                1_000,
            ))
            .expect("create")
    );

    // PR #20 attaches to step 1 while step 1 is working, and has a PR film.
    let mut prs = SessionPullRequests::default();
    prs.record(
        RepositoryName::parse("example/board"),
        20,
        Some("feat/clip"),
        Some(1_050),
        PullRequestSource::Opened,
    );
    let known = [KnownPullRequest {
        repository: RepositoryName::parse("example/board").expect("repo"),
        number: 20,
        title: "Ship clip PR".to_owned(),
        branch: "feat/clip".to_owned(),
        state: StoryPullRequestState::Merged,
        created_ms: Some(1_000),
        updated_ms: Some(1_100),
        finished_ms: Some(1_100),
        present: PullRequestPresentFacts {
            has_picture: true,
            has_film: MediaPresence::Yes,
            ..PullRequestPresentFacts::default()
        },
    }];
    let work = work_with_shows(
        "panel-1",
        "sess-1",
        "/example/board",
        &[("[show film-pref] Clip | film: local.mp4 | step: 1", Some(1_150))],
        prs,
        1_200,
    );
    assert!(
        store
            .record_session_work_with_context(&work, &known, &[], None)
            .expect("record work")
    );

    lane.steps[0].mark = AgentLaneMark::Done as i32;
    assert!(
        store
            .record_panel_observed(&make_facts(
                "panel-1",
                "claude",
                "sess-1",
                "/example/board",
                Some(make_why("Ship clip", "Ship clip", Some(lane))),
                1_300,
            ))
            .expect("done")
    );

    let st = story_by_slug(&store, "film-pref");
    let snap = build_story_snapshot(&[st], &[], &known, 1);
    let piece = &snap.rows[0].pieces[0];
    let key = piece.film.as_ref().expect("film").key.as_str();
    assert_eq!(
        snap.film_sources.get(key),
        Some(&StoryFilmSource::ShowFile {
            session_folder: PathBuf::from("/example/board"),
            path: PathBuf::from("local.mp4"),
        })
    );
    assert_eq!(
        snap.film_fallbacks.get(key),
        Some(&StoryFilmSource::PullRequest {
            repository: "example/board".to_owned(),
            number: 20,
        })
    );
}

#[test]
fn story_shows_enforce_64_cap_oldest_out_and_cascade_on_delete() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    let mut store = StoryStore::open(&path).expect("open");

    assert!(
        store
            .record_panel_observed(&make_facts(
                "panel-cap",
                "claude",
                "sess-cap",
                "/example/board",
                Some(make_why(
                    "Cap test",
                    "Cap test",
                    Some(make_lane("cap-slug", AgentLaneState::Working, "Cap")),
                )),
                1_000,
            ))
            .expect("create")
    );

    // Insert 70 shows across 3 batches (respecting 32-per-session cap per batch).
    for batch_start in [0_usize, 30, 60] {
        let batch_end = (batch_start + 30).min(70);
        let mut shows = SessionShows::default();
        for idx in batch_start..batch_end {
            let line = parse_show_line(&format!("[show cap-slug] Item {idx:02} | pictures")).expect("parse");
            shows.record(line, Some(2_000 + i64::try_from(idx).expect("i64")));
        }
        let work = SessionWorkFacts {
            panel: "panel-cap".to_owned(),
            agent: "claude".to_owned(),
            session_id: "sess-cap".to_owned(),
            folder: "/example/board".to_owned(),
            pull_requests: SessionPullRequests::default(),
            shows,
            tokens: None,
            tokens_complete: false,
            now_ms: 3_000,
        };
        assert!(store.record_session_work(&work).expect("record batch"));
    }

    let st = story_by_slug(&store, "cap-slug");
    assert_eq!(st.shows.len(), MAX_STORY_SHOWS);
    assert_eq!(st.shows[0].show_key, "item 06", "oldest 6 shows evicted first");
    assert_eq!(st.shows[MAX_STORY_SHOWS - 1].show_key, "item 69");

    // Re-offering an already-evicted oldest show writes nothing.
    let mut old_shows = SessionShows::default();
    old_shows.record(
        parse_show_line("[show cap-slug] Item 00 | pictures").expect("parse"),
        Some(2_000),
    );
    let old_work = SessionWorkFacts {
        panel: "panel-cap".to_owned(),
        agent: "claude".to_owned(),
        session_id: "sess-cap".to_owned(),
        folder: "/example/board".to_owned(),
        pull_requests: SessionPullRequests::default(),
        shows: old_shows,
        tokens: None,
        tokens_complete: false,
        now_ms: 4_000,
    };
    assert!(!store.record_session_work(&old_work).expect("old show ignored"));

    // Deleting the story cascades to `story_shows`.
    store
        .connection_for_test()
        .execute("DELETE FROM stories WHERE id = ?1", [&st.id])
        .expect("delete story");
    let remaining: i64 = store
        .connection_for_test()
        .query_row("SELECT COUNT(*) FROM story_shows WHERE story_id = ?1", [&st.id], |r| {
            r.get(0)
        })
        .expect("count shows");
    assert_eq!(remaining, 0);
}

#[test]
fn snapshot_clears_bad_stored_try_address_and_logs_no_show_text() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");

    let events = super::worker::capture_tracing(|| {
        let mut store = StoryStore::open(&path).expect("open");
        assert!(
            store
                .record_panel_observed(&make_facts(
                    "panel-priv",
                    "claude",
                    "sess-priv",
                    "/example/CANARY_FOLDER",
                    Some(make_why(
                        "Ask",
                        "Ask",
                        Some(make_lane("priv-slug", AgentLaneState::Working, "Work")),
                    )),
                    1_000,
                ))
                .expect("create")
        );
        let work = work_with_shows(
            "panel-priv",
            "sess-priv",
            "/example/CANARY_FOLDER",
            &[
                (
                    "[show priv-slug] CANARY_SHOW_TITLE | film: CANARY_CLIP_PATH.mp4 | says: CANARY_SHOW_SENTENCE",
                    Some(1_100),
                ),
                (
                    "[show priv-slug] CANARY_TRY_TITLE | try: http://localhost:5173/CANARY_TRY_ROUTE",
                    Some(1_200),
                ),
            ],
            SessionPullRequests::default(),
            1_300,
        );
        assert!(store.record_session_work(&work).expect("record shows"));

        // Tamper a stored try value to a foreign host: snapshot must clear `try_address` to empty.
        store
            .connection_for_test()
            .execute(
                "UPDATE story_shows SET value = 'http://evil.example:3000/bad' WHERE show_key = 'canary_try_title'",
                [],
            )
            .expect("tamper try");
        let st = story_by_slug(&store, "priv-slug");
        let snap = build_story_snapshot(&[st], &[], &[], 1);
        let try_piece = snap.rows[0]
            .pieces
            .iter()
            .find(|p| p.title == "CANARY_TRY_TITLE")
            .expect("try piece");
        assert!(try_piece.try_address.is_empty(), "foreign host must clear to empty");
    });

    let all_logs = format!("{events:?}");
    for secret in [
        "CANARY_FOLDER",
        "CANARY_SHOW_TITLE",
        "CANARY_CLIP_PATH",
        "CANARY_SHOW_SENTENCE",
        "CANARY_TRY_TITLE",
        "CANARY_TRY_ROUTE",
    ] {
        assert!(!all_logs.contains(secret), "log leaked {secret}: {all_logs}");
    }
}

#[test]
fn a_show_keeps_its_step_and_folder_when_the_plan_and_the_folder_change_later() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut store = StoryStore::open(&temp.path().join("stories.sqlite")).expect("open");
    let mut lane = make_lane("replan", AgentLaneState::Working, "Replan");
    let mut observe = |store: &mut StoryStore, steps: &[(&str, AgentLaneMark)], now_ms: i64| {
        lane.steps = steps.iter().map(|&(text, mark)| make_step(text, mark, "")).collect();
        let why = Some(make_why("Replan", "Replan", Some(lane.clone())));
        let facts = make_facts("panel-1", "claude", "sess-1", "/example/board", why, now_ms);
        store.record_panel_observed(&facts).expect("observe");
    };
    let shown = |store: &mut StoryStore, folder: &str, now_ms: i64| {
        let lines = [
            ("[show replan] Login clip | film: login.mp4 | step: 1", Some(1_100)),
            ("[show replan] Draft | question: Is this right? | step: 2", Some(1_100)),
        ];
        let work = work_with_shows(
            "panel-1",
            "sess-1",
            folder,
            &lines,
            SessionPullRequests::default(),
            now_ms,
        );
        store
            .record_session_work_with_context(&work, &[], &[], None)
            .expect("record work")
    };

    observe(
        &mut store,
        &[
            ("Record login", AgentLaneMark::Done),
            ("Draft export", AgentLaneMark::None),
        ],
        1_000,
    );
    assert!(shown(&mut store, "/example/board", 1_100));
    let first = story_by_slug(&store, "replan");
    assert_eq!(first.pieces.len(), 1, "the second line waits for its step");

    // The new plan has other steps under the same numbers, and no step "Draft export".
    observe(
        &mut store,
        &[("Tidy menu", AgentLaneMark::Done), ("Ship it", AgentLaneMark::None)],
        2_000,
    );
    assert!(
        !shown(&mut store, "/example/other", 2_100),
        "the same lines write nothing"
    );
    let later = story_by_slug(&store, "replan");
    let keys: Vec<_> = later
        .shows
        .iter()
        .map(|show| (show.step_key.as_deref(), show.folder.as_str()))
        .collect();
    assert_eq!(
        keys,
        [
            (Some("draft export"), "/example/board"),
            (Some("record login"), "/example/board"),
        ]
    );

    let snap = build_story_snapshot(std::slice::from_ref(&later), &[], &[], 1);
    let kinds: Vec<_> = snap.rows[0]
        .pieces
        .iter()
        .map(|piece| (piece.title.as_str(), piece.kind()))
        .collect();
    assert!(
        kinds.contains(&("Record login", ProtoStoryPieceKind::Film)),
        "{kinds:?}"
    );
    assert!(
        kinds.contains(&("Tidy menu", ProtoStoryPieceKind::Unspecified)),
        "{kinds:?}"
    );
    assert!(
        kinds.contains(&("Draft", ProtoStoryPieceKind::Question)),
        "a step that left the plan does not hide the line: {kinds:?}"
    );
}
