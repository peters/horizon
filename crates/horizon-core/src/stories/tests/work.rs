use crate::agent_work::sync_why::{AgentLaneMark, AgentLaneState};
use crate::agent_work::{PullRequestSource, RepositoryName, SessionPullRequests, SessionShows, TokenTotals};

use super::super::{
    KnownPullRequest, MAX_STORY_PIECE_TITLE_CHARS, MAX_STORY_PIECES, MAX_STORY_PULL_REQUESTS, PullRequestListSlot,
    PullRequestPresentFacts, SessionWorkFacts, StoryPieceKind, StoryPullRequestState, StoryStore,
};
use super::{make_facts, make_lane, make_step, make_why};

fn known_pr(repo: &str, number: u64, title: &str, state: StoryPullRequestState, created: i64) -> KnownPullRequest {
    KnownPullRequest {
        repository: RepositoryName::parse(repo).expect("repo"),
        number,
        title: title.to_owned(),
        branch: format!("feat/pr-{number}"),
        state,
        created_ms: Some(created),
        updated_ms: Some(created + 50),
        finished_ms: state.is_finished().then_some(created + 100),
        present: PullRequestPresentFacts::default(),
    }
}

#[test]
fn pull_request_list_slot_newest_wins_and_take_if_newer() {
    let slot = PullRequestListSlot::new();
    assert!(!slot.has_unread());
    assert!(slot.take_if_newer().is_none());
    assert!(slot.latest().is_empty());

    let first = vec![known_pr(
        "example/board",
        1,
        "First",
        StoryPullRequestState::Open,
        1_000,
    )];
    let second = vec![known_pr(
        "example/board",
        2,
        "Second",
        StoryPullRequestState::Merged,
        2_000,
    )];

    let g1 = slot.replace(first);
    let g2 = slot.replace(second.clone());
    assert_ne!(g1, g2);
    assert!(slot.has_unread());

    // Newest wins.
    let taken = slot.take_if_newer().expect("unread snapshot");
    assert_eq!(*taken, second);
    assert!(!slot.has_unread());
    assert!(slot.take_if_newer().is_none());
    // Latest still holds the snapshot after taking.
    assert_eq!(*slot.latest(), second);
}

fn story_by_slug(store: &StoryStore, slug: &str) -> super::super::Story {
    store
        .recent(10)
        .expect("recent")
        .into_iter()
        .find(|s| s.slug.as_deref() == Some(slug))
        .expect("story by slug")
}

fn assert_pr_and_piece_bounds_and_cascade(store: &mut StoryStore) {
    let mut pr_cap_list = Vec::new();
    let mut batches = Vec::new();
    for batch in 0..2 {
        let mut batch_prs = SessionPullRequests::default();
        for i in 0..40_u64 {
            let num = 100 + batch * 40 + i;
            batch_prs.record(
                RepositoryName::parse("example/board"),
                num,
                None,
                Some(3_000 + i64::try_from(num).unwrap_or(0)),
                PullRequestSource::Opened,
            );
            pr_cap_list.push(known_pr(
                "example/board",
                num,
                &format!("PR {num}"),
                StoryPullRequestState::Merged,
                3_000 + i64::try_from(num).unwrap_or(0),
            ));
        }
        let batch_work = SessionWorkFacts {
            panel: "panel-b".to_owned(),
            agent: "claude".to_owned(),
            session_id: "sess-b".to_owned(),
            folder: "/example/board".to_owned(),
            pull_requests: batch_prs,
            shows: SessionShows::default(),
            tokens: None,
            tokens_complete: false,
            now_ms: 5_000,
        };
        assert!(
            store
                .record_session_work_with_context(&batch_work, &pr_cap_list, &[], None)
                .expect("batch prs")
        );
        batches.push(batch_work);
    }
    let st_b = story_by_slug(store, "story-b");
    assert_eq!(st_b.pull_requests.len(), MAX_STORY_PULL_REQUESTS);
    assert_eq!(st_b.pieces.len(), MAX_STORY_PIECES);
    assert!(st_b.pull_requests.iter().all(|pr| pr.number >= 116));

    // The session still claims the pull requests that the cap removed. They stay out, and nothing is written.
    for mut batch_work in batches {
        batch_work.now_ms = 5_500;
        assert!(
            !store
                .record_session_work_with_context(&batch_work, &pr_cap_list, &[], None)
                .expect("same prs again")
        );
        assert!(
            !store
                .apply_known_pull_requests(&pr_cap_list, &[&batch_work], 5_500)
                .expect("same list again")
        );
    }
    assert_eq!(story_by_slug(store, "story-b"), st_b);

    assert!(store.record_panel_closed("panel-b", 6_000).expect("close b"));
    store
        .connection_for_test()
        .execute("DELETE FROM stories WHERE id = ?1", [&st_b.id])
        .expect("delete story b");
    let remaining_prs: i64 = store
        .connection_for_test()
        .query_row("SELECT COUNT(*) FROM story_prs WHERE story_id = ?1", [&st_b.id], |r| {
            r.get(0)
        })
        .expect("count prs");
    let remaining_pieces: i64 = store
        .connection_for_test()
        .query_row(
            "SELECT COUNT(*) FROM story_pieces WHERE story_id = ?1",
            [&st_b.id],
            |r| r.get(0),
        )
        .expect("count pieces");
    assert_eq!((remaining_prs, remaining_pieces), (0, 0));
}

fn assert_opened_move_and_step_delta(
    store: &mut StoryStore,
    lane_a: &mut crate::agent_work::sync_why::AgentLane,
    work_a: SessionWorkFacts,
    list: &[KnownPullRequest],
) {
    let mut prs_b = SessionPullRequests::default();
    prs_b.record(
        RepositoryName::parse("EXAMPLE/BOARD"),
        10,
        Some("feat/join"),
        Some(1_300),
        PullRequestSource::Opened,
    );
    let work_b = SessionWorkFacts {
        panel: "panel-b".to_owned(),
        agent: "claude".to_owned(),
        session_id: "sess-b".to_owned(),
        folder: "/example/board".to_owned(),
        pull_requests: prs_b,
        shows: SessionShows::default(),
        tokens: None,
        tokens_complete: false,
        now_ms: 1_300,
    };
    assert!(
        store
            .record_session_work_with_context(&work_b, list, &[&work_a], None)
            .expect("opened wins")
    );
    assert!(story_by_slug(store, "story-a").pull_requests.is_empty());
    let st_b = story_by_slug(store, "story-b");
    assert_eq!(st_b.pull_requests.len(), 1);
    assert_eq!(st_b.pull_requests[0].source, PullRequestSource::Opened);
    assert_eq!(st_b.pieces.len(), 1);
    assert_eq!(st_b.pieces[0].kind, StoryPieceKind::PullRequest);

    lane_a.steps = vec![make_step("Implement join", AgentLaneMark::Done, "")];
    assert!(
        store
            .record_panel_observed(&make_facts(
                "panel-a",
                "claude",
                "sess-a",
                "/example/board",
                Some(make_why("Ask A", "Ask A", Some(lane_a.clone()))),
                2_000,
            ))
            .expect("step done")
    );
    let work_a_done = SessionWorkFacts {
        tokens: Some(TokenTotals {
            input: 250,
            cache_write: 300,
            cache_read: 600,
            output: 550,
        }),
        now_ms: 2_000,
        ..work_a
    };
    assert!(store.record_session_work(&work_a_done).expect("same-pass tokens"));
    let st_a = story_by_slug(store, "story-a");
    assert_eq!(st_a.pieces.len(), 1);
    assert_eq!(st_a.pieces[0].kind, StoryPieceKind::Step);
    assert_eq!(
        st_a.pieces[0].tokens,
        Some(TokenTotals {
            input: 150,
            cache_write: 100,
            cache_read: 300,
            output: 150,
        })
    );
}

#[test]
fn store_joins_prs_tokens_and_pieces_and_enforces_case_insensitive_pk_and_bounds() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    let mut store = StoryStore::open(&path).expect("open");

    let mut lane_a = make_lane("story-a", AgentLaneState::Working, "Story A");
    lane_a.steps = vec![make_step("Implement join", AgentLaneMark::Working, "")];
    assert!(
        store
            .record_panel_observed(&make_facts(
                "panel-a",
                "claude",
                "sess-a",
                "/example/board",
                Some(make_why("Ask A", "Ask A", Some(lane_a.clone()))),
                1_000,
            ))
            .expect("story a")
    );
    assert!(
        store
            .record_panel_observed(&make_facts(
                "panel-b",
                "claude",
                "sess-b",
                "/example/board",
                Some(make_why(
                    "Ask B",
                    "Ask B",
                    Some(make_lane("story-b", AgentLaneState::Working, "Story B")),
                )),
                1_000,
            ))
            .expect("story b")
    );

    let mut prs_a = SessionPullRequests::default();
    prs_a.record(
        RepositoryName::parse("Example/Board"),
        10,
        Some("feat/join"),
        Some(1_100),
        PullRequestSource::Linked,
    );
    let work_a = SessionWorkFacts {
        panel: "panel-a".to_owned(),
        agent: "claude".to_owned(),
        session_id: "sess-a".to_owned(),
        folder: "/example/board".to_owned(),
        pull_requests: prs_a,
        shows: SessionShows::default(),
        tokens: Some(TokenTotals {
            input: 100,
            cache_write: 200,
            cache_read: 300,
            output: 400,
        }),
        tokens_complete: true,
        now_ms: 1_000,
    };
    assert!(
        store
            .record_session_work(&work_a)
            .expect("tokens recorded, PR undecided")
    );
    assert!(story_by_slug(&store, "story-a").pull_requests.is_empty());

    let long_title = "T".repeat(MAX_STORY_PIECE_TITLE_CHARS + 50);
    let list = vec![known_pr(
        "example/board",
        10,
        &long_title,
        StoryPullRequestState::Merged,
        1_050,
    )];
    assert!(
        store
            .apply_known_pull_requests(&list, &[&work_a], 1_200)
            .expect("apply list")
    );
    let st_a = story_by_slug(&store, "story-a");
    assert_eq!(st_a.pull_requests.len(), 1);
    assert_eq!(st_a.pull_requests[0].step_key.as_deref(), Some("implement join"));
    assert_eq!(st_a.pull_requests[0].title.chars().count(), MAX_STORY_PIECE_TITLE_CHARS);
    assert!(st_a.pieces.is_empty());

    assert_opened_move_and_step_delta(&mut store, &mut lane_a, work_a, &list);
    assert_pr_and_piece_bounds_and_cascade(&mut store);
}

fn opened_work(panel: &str, session: &str, prs: &[(u64, i64)], now_ms: i64) -> SessionWorkFacts {
    let mut pull_requests = SessionPullRequests::default();
    for &(number, seen_ms) in prs {
        pull_requests.record(
            RepositoryName::parse("example/board"),
            number,
            None,
            Some(seen_ms),
            PullRequestSource::Opened,
        );
    }
    SessionWorkFacts {
        panel: panel.to_owned(),
        agent: "claude".to_owned(),
        session_id: session.to_owned(),
        folder: "/example/board".to_owned(),
        pull_requests,
        shows: SessionShows::default(),
        tokens: None,
        tokens_complete: false,
        now_ms,
    }
}

fn piece_and_pr_numbers(store: &StoryStore, slug: &str) -> (Vec<u64>, Vec<u64>) {
    let found = story_by_slug(store, slug);
    let mut pull_requests: Vec<u64> = found.pull_requests.iter().map(|pr| pr.number).collect();
    pull_requests.sort_unstable();
    (
        found.pieces.iter().filter_map(|piece| piece.number).collect(),
        pull_requests,
    )
}

#[test]
fn a_pull_request_that_the_cap_removed_keeps_its_piece() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut store = StoryStore::open(&temp.path().join("stories.sqlite")).expect("open");
    for (panel, session, slug) in [("panel-a", "sess-a", "story-a"), ("panel-b", "sess-b", "story-b")] {
        let lane = make_lane(slug, AgentLaneState::Working, slug);
        let facts = make_facts(
            panel,
            "claude",
            session,
            "/example/board",
            Some(make_why("Ask", "Ask", Some(lane))),
            1_000,
        );
        assert!(store.record_panel_observed(&facts).expect("story"));
    }
    let merged = |number: u64| known_pr("example/board", number, "Merged", StoryPullRequestState::Merged, 2_000);

    let full: Vec<(u64, i64)> = (1..=64).map(|number| (number, 1_100)).collect();
    assert!(
        store
            .record_session_work(&opened_work("panel-a", "sess-a", &full, 1_200))
            .expect("64 open pull requests")
    );

    // Number 1 merges in the same event that brings number 65.
    let event = opened_work("panel-a", "sess-a", &[(1, 1_100), (65, 1_300)], 2_200);
    assert!(
        store
            .record_session_work_with_context(&event, &[merged(1)], &[], None)
            .expect("merge and join in one event")
    );
    assert_eq!(
        piece_and_pr_numbers(&store, "story-a"),
        (vec![1], (2..=65).collect::<Vec<u64>>())
    );

    // Number 2 merges first, and number 66 comes later.
    assert!(
        store
            .apply_known_pull_requests(&[merged(2)], &[], 2_300)
            .expect("merge")
    );
    let event = opened_work("panel-a", "sess-a", &[(1, 1_100), (2, 1_100), (66, 1_400)], 2_400);
    let list = [merged(1), merged(2)];
    assert!(
        store
            .record_session_work_with_context(&event, &list, &[], None)
            .expect("join")
    );
    let expected = (vec![1, 2], (3..=66).collect::<Vec<u64>>());
    let mut found = piece_and_pr_numbers(&store, "story-a");
    found.0.sort_unstable();
    assert_eq!(found, expected);
    assert!(
        !store
            .record_session_work_with_context(&event, &list, &[], None)
            .expect("the same event writes nothing")
    );

    // Another story opened number 2, so the piece goes there and leaves the first story.
    let other = opened_work("panel-b", "sess-b", &[(2, 1_050)], 2_500);
    assert!(
        store
            .record_session_work_with_context(&other, &list, &[], None)
            .expect("other story")
    );
    assert_eq!(piece_and_pr_numbers(&store, "story-a").0, vec![1]);
    assert_eq!(piece_and_pr_numbers(&store, "story-b"), (vec![2], vec![2]));
}

#[test]
fn equal_work_and_pr_list_events_write_nothing_and_updated_ms_rules() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    let mut store = StoryStore::open(&path).expect("open");

    assert!(
        store
            .record_panel_observed(&make_facts(
                "panel-1",
                "claude",
                "sess-1",
                "/example/board",
                Some(make_why(
                    "Ask",
                    "Ask",
                    Some(make_lane("slug-1", AgentLaneState::Working, "Story 1")),
                )),
                1_000,
            ))
            .expect("create")
    );
    let base_updated = store.recent(1).expect("recent")[0].updated_ms;
    assert_eq!(base_updated, 1_000);

    // Token totals alone do NOT change updated_ms.
    let tok_work = SessionWorkFacts {
        panel: "panel-1".to_owned(),
        agent: "claude".to_owned(),
        session_id: "sess-1".to_owned(),
        folder: "/example/board".to_owned(),
        pull_requests: SessionPullRequests::default(),
        shows: SessionShows::default(),
        tokens: Some(TokenTotals {
            input: 500,
            cache_write: 0,
            cache_read: 0,
            output: 100,
        }),
        tokens_complete: true,
        now_ms: 2_000,
    };
    assert!(store.record_session_work(&tok_work).expect("record tokens"));
    assert_eq!(
        store.recent(1).expect("recent")[0].updated_ms,
        1_000,
        "token totals alone must not change updated_ms"
    );

    // Repeating the equal work event writes nothing.
    let writes_before = store.write_count();
    assert!(!store.record_session_work(&tok_work).expect("repeat tokens"));
    assert_eq!(store.write_count(), writes_before);

    // A new pull request DOES advance updated_ms.
    let mut prs = SessionPullRequests::default();
    prs.record(
        RepositoryName::parse("example/board"),
        55,
        Some("feat/new"),
        Some(3_000),
        PullRequestSource::Opened,
    );
    let pr_work = SessionWorkFacts {
        pull_requests: prs,
        now_ms: 3_000,
        ..tok_work
    };
    assert!(store.record_session_work(&pr_work).expect("new pr"));
    assert_eq!(store.recent(1).expect("recent")[0].updated_ms, 3_000);

    // Repeating equal work event with PR writes nothing.
    let writes_before = store.write_count();
    assert!(!store.record_session_work(&pr_work).expect("repeat pr"));
    assert_eq!(store.write_count(), writes_before);

    // Merging the PR creates a new piece and DOES advance updated_ms.
    let merged_list = vec![known_pr(
        "example/board",
        55,
        "Shipped change",
        StoryPullRequestState::Merged,
        2_950,
    )];
    assert!(
        store
            .apply_known_pull_requests(&merged_list, &[&pr_work], 4_000)
            .expect("merge pr")
    );
    assert_eq!(store.recent(1).expect("recent")[0].updated_ms, 4_000);

    // Repeating the equal PR list writes nothing.
    let writes_before = store.write_count();
    assert!(
        !store
            .apply_known_pull_requests(&merged_list, &[&pr_work], 4_500)
            .expect("repeat list")
    );
    assert_eq!(store.write_count(), writes_before);
}

#[test]
fn recent_loads_stories_with_fixed_number_of_queries() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    let mut store = StoryStore::open(&path).expect("open");

    for idx in 0..20_i64 {
        let mut lane = make_lane(&format!("slug-{idx}"), AgentLaneState::Working, &format!("Story {idx}"));
        lane.steps = vec![make_step("Done step", AgentLaneMark::Done, "")];
        assert!(
            store
                .record_panel_observed(&make_facts(
                    &format!("panel-{idx}"),
                    "claude",
                    &format!("sess-{idx}"),
                    "/example/board",
                    Some(make_why("Ask", "Ask", Some(lane))),
                    1_000 + idx,
                ))
                .expect("create")
        );
    }

    let (one, count_for_1) = store.recent_with_query_count(1).expect("recent 1");
    let (twenty, count_for_20) = store.recent_with_query_count(20).expect("recent 20");

    assert_eq!(one.len(), 1);
    assert_eq!(twenty.len(), 20);
    assert_eq!(count_for_1, 6, "recent(1) must use 6 fixed queries");
    assert_eq!(count_for_20, 6, "recent(20) must use the same 6 fixed queries, not N+1");
}

/// The ask after a clear makes a story of its own until the lane names the continued story.
#[test]
fn an_absorbed_story_gives_its_pull_requests_pieces_and_tokens_to_the_continued_story() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut store = StoryStore::open(&temp.path().join("stories.sqlite")).expect("open");
    let observe = |store: &mut StoryStore, session: &str, ask: &str, slug: Option<&str>, now_ms: i64| {
        let lane = slug.map(|slug| make_lane(slug, AgentLaneState::Working, "Build alpha"));
        let why = Some(make_why(ask, ask, lane));
        let facts = make_facts("panel-a", "claude", session, "/example/board", why, now_ms);
        assert!(store.record_panel_observed(&facts).expect("observe"));
    };
    let work = |session: &str, number: u64, output: u64, now_ms: i64| {
        let mut pull_requests = SessionPullRequests::default();
        pull_requests.record(
            RepositoryName::parse("example/board"),
            number,
            None,
            Some(now_ms),
            PullRequestSource::Opened,
        );
        SessionWorkFacts {
            panel: "panel-a".to_owned(),
            agent: "claude".to_owned(),
            session_id: session.to_owned(),
            folder: "/example/board".to_owned(),
            pull_requests,
            shows: SessionShows::default(),
            tokens: Some(TokenTotals {
                output,
                ..TokenTotals::ZERO
            }),
            tokens_complete: true,
            now_ms,
        }
    };

    observe(&mut store, "sess-1", "First ask", Some("alpha"), 1_000);
    assert!(
        store
            .record_session_work(&work("sess-1", 10, 100, 1_000))
            .expect("work")
    );
    observe(&mut store, "sess-2", "Ask after the clear", None, 5_000);
    assert!(store.record_session_work(&work("sess-2", 11, 40, 5_100)).expect("work"));
    let list = [known_pr(
        "example/board",
        11,
        "Second result",
        StoryPullRequestState::Merged,
        5_100,
    )];
    assert!(store.apply_known_pull_requests(&list, &[], 5_300).expect("list"));
    let early = store.recent(10).expect("recent");
    assert_eq!(early.len(), 2);
    let early = early.into_iter().find(|story| story.slug.is_none()).expect("early");
    assert_eq!(early.pieces.len(), 1);

    observe(&mut store, "sess-2", "Ask after the clear", Some("alpha"), 9_000);

    let stories = store.recent(10).expect("recent");
    assert_eq!(stories.len(), 1);
    let alpha = &stories[0];
    let mut numbers: Vec<u64> = alpha.pull_requests.iter().map(|pr| pr.number).collect();
    numbers.sort_unstable();
    assert_eq!(numbers, vec![10, 11]);
    assert_eq!(alpha.pieces.len(), 1);
    assert_eq!(alpha.pieces[0].id, early.pieces[0].id);
    assert_eq!(alpha.pieces[0].title, "Second result");
    assert_eq!(alpha.tokens.expect("tokens").totals.output, 140);

    assert!(store.record_session_work(&work("sess-2", 11, 60, 9_500)).expect("work"));
    let alpha = story_by_slug(&store, "alpha");
    assert_eq!(alpha.tokens.expect("tokens").totals.output, 160);
}
