use crate::agent_work::{PullRequestSource, RepositoryName, SessionPullRequest, TokenTotals};

use super::super::{
    ExistingStoryPr, KnownPullRequest, LINKED_PR_MAX_AGE_MS, MAX_STORY_PIECES, MediaPresence, PrClaim, PrJoinDecision,
    PullRequestPresentFacts, ReconcilePiecesInput, STEP_PR_MAX_AGE_MS, SessionStorySpan, SessionTokenState,
    StepStartRecord, StoryPiece, StoryPieceKind, StoryPullRequest, StoryPullRequestState, StoryStep, StoryStepMark,
    StoryTokens, advance_session_tokens, decide_pr_join, has_repository, normalize_step_key, pick_step_for_pr,
    pick_story_for_pr, rebase_reopened_session_tokens, reconcile_story_steps_and_pieces, select_evicted_story_prs,
    session_row_tokens, story_tokens_from_sessions,
};

fn tok(input: u64, cache_write: u64, cache_read: u64, output: u64) -> TokenTotals {
    TokenTotals {
        input,
        cache_write,
        cache_read,
        output,
    }
}

fn known_pr(repo: &str, number: u64, created_ms: Option<i64>, state: StoryPullRequestState) -> KnownPullRequest {
    KnownPullRequest {
        repository: RepositoryName::parse(repo).expect("repo"),
        number,
        title: format!("PR {number}"),
        branch: format!("feat/pr-{number}"),
        state,
        created_ms,
        updated_ms: created_ms,
        finished_ms: (state.is_finished()).then_some(created_ms.unwrap_or(0) + 100),
        present: PullRequestPresentFacts::default(),
    }
}

#[test]
fn rule_1_story_selection_table() {
    let spans = vec![
        SessionStorySpan {
            story_id: "s1".to_owned(),
            first_ms: 1_000,
            ended_ms: Some(2_000),
        },
        SessionStorySpan {
            story_id: "s2".to_owned(),
            first_ms: 3_000,
            ended_ms: None,
        },
    ];

    let cases: &[(&str, Option<i64>, Option<&str>)] = &[
        ("before first story is covered by first story", Some(500), Some("s1")),
        ("inside first story", Some(1_500), Some("s1")),
        ("at end of first story", Some(2_000), Some("s1")),
        ("inside gap between ended s1 and s2", Some(2_500), None),
        ("at start of second story", Some(3_000), Some("s2")),
        ("after start of live second story", Some(5_000), Some("s2")),
        ("without time picks live story", None, Some("s2")),
    ];

    for (label, seen_ms, expected) in cases {
        assert_eq!(pick_story_for_pr(&spans, *seen_ms), *expected, "{label}");
    }

    // Without a live story, `None` time matches no story.
    let all_ended = vec![SessionStorySpan {
        story_id: "s1".to_owned(),
        first_ms: 1_000,
        ended_ms: Some(2_000),
    }];
    assert_eq!(pick_story_for_pr(&all_ended, None), None);
    assert_eq!(pick_story_for_pr(&all_ended, Some(500)), Some("s1"));

    // Returning to story 1 (reopened): s1 covers [1000, +inf), s2 covers [2000, 3000].
    let reopened = vec![
        SessionStorySpan {
            story_id: "s1".to_owned(),
            first_ms: 1_000,
            ended_ms: None,
        },
        SessionStorySpan {
            story_id: "s2".to_owned(),
            first_ms: 2_000,
            ended_ms: Some(3_000),
        },
    ];
    assert_eq!(pick_story_for_pr(&reopened, Some(1_500)), Some("s1"));
    assert_eq!(pick_story_for_pr(&reopened, Some(2_500)), Some("s2"));
    assert_eq!(pick_story_for_pr(&reopened, Some(3_500)), Some("s1"));
}

fn make_pr_claim(agent: &str, sid: &str, story: Option<&str>, source: PullRequestSource, ms: Option<i64>) -> PrClaim {
    PrClaim {
        agent: agent.to_owned(),
        session_id: sid.to_owned(),
        story_id: story.map(str::to_owned),
        source,
        first_seen_at_ms: ms,
    }
}

fn assert_rule_3_precedence_cases(known: &KnownPullRequest, created: i64) {
    // Rule 3: Opened wins over Linked, also later: it moves from old story to new story.
    let existing_linked = ExistingStoryPr {
        story_id: "st-linked".to_owned(),
        source: PullRequestSource::Linked,
        first_ms: Some(created + 100),
        step_key: Some("old step".to_owned()),
    };
    assert_eq!(
        decide_pr_join(
            Some(&existing_linked),
            &[make_pr_claim(
                "claude",
                "s-open",
                Some("st-opened"),
                PullRequestSource::Opened,
                Some(created + 5_000),
            )],
            Some(known),
        ),
        PrJoinDecision::Attach {
            story_id: "st-opened".to_owned(),
            source: PullRequestSource::Opened,
            first_ms: Some(created + 5_000),
            moved_from: Some("st-linked".to_owned()),
        }
    );

    // Rule 3: Two Opened -> earliest wins; later Opened does not displace earlier Opened.
    let existing_opened = ExistingStoryPr {
        story_id: "st-second".to_owned(),
        source: PullRequestSource::Opened,
        first_ms: Some(2_000),
        step_key: None,
    };
    assert_eq!(
        decide_pr_join(
            Some(&existing_opened),
            &[make_pr_claim(
                "claude",
                "s-first",
                Some("st-first"),
                PullRequestSource::Opened,
                Some(1_000),
            )],
            None,
        ),
        PrJoinDecision::Attach {
            story_id: "st-first".to_owned(),
            source: PullRequestSource::Opened,
            first_ms: Some(1_000),
            moved_from: Some("st-second".to_owned()),
        }
    );
    assert_eq!(
        decide_pr_join(
            Some(&existing_opened),
            &[make_pr_claim(
                "claude",
                "s-third",
                Some("st-third"),
                PullRequestSource::Opened,
                Some(3_000),
            )],
            None,
        ),
        PrJoinDecision::NoChange
    );
}

fn assert_rule_2_linked_cases(known: &KnownPullRequest, created: i64) {
    assert_eq!(
        decide_pr_join(
            None,
            &[make_pr_claim(
                "claude",
                "s1",
                Some("st1"),
                PullRequestSource::Linked,
                Some(created + 1_000),
            )],
            None,
        ),
        PrJoinDecision::NoChange
    );
    assert_eq!(
        decide_pr_join(
            None,
            &[make_pr_claim(
                "claude",
                "s1",
                Some("st1"),
                PullRequestSource::Linked,
                Some(created + LINKED_PR_MAX_AGE_MS),
            )],
            Some(known),
        ),
        PrJoinDecision::Attach {
            story_id: "st1".to_owned(),
            source: PullRequestSource::Linked,
            first_ms: Some(created + LINKED_PR_MAX_AGE_MS),
            moved_from: None,
        }
    );
    assert_eq!(
        decide_pr_join(
            None,
            &[make_pr_claim(
                "claude",
                "s1",
                Some("st1"),
                PullRequestSource::Linked,
                Some(created + LINKED_PR_MAX_AGE_MS + 1),
            )],
            Some(known),
        ),
        PrJoinDecision::NoChange
    );
    assert_eq!(
        decide_pr_join(
            None,
            &[
                make_pr_claim(
                    "claude",
                    "s-earlier",
                    None,
                    PullRequestSource::Linked,
                    Some(created + 500),
                ),
                make_pr_claim(
                    "claude",
                    "s-later",
                    Some("st-later"),
                    PullRequestSource::Linked,
                    Some(created + 1_000),
                ),
            ],
            Some(known),
        ),
        PrJoinDecision::NoChange
    );
}

#[test]
fn rule_2_3_4_pr_join_table() {
    let without_repo = SessionPullRequest {
        repository: None,
        number: 10,
        branch: None,
        first_seen_at_ms: Some(1_000),
        source: PullRequestSource::Opened,
    };
    assert!(!has_repository(&without_repo));
    assert!(has_repository(&SessionPullRequest {
        repository: RepositoryName::parse("example/board"),
        ..without_repo
    }));

    let created = 10_000_i64;
    let known = known_pr("example/board", 5, Some(created), StoryPullRequestState::Open);

    assert_eq!(
        decide_pr_join(
            None,
            &[make_pr_claim(
                "claude",
                "s1",
                Some("st1"),
                PullRequestSource::Opened,
                Some(50_000),
            )],
            None,
        ),
        PrJoinDecision::Attach {
            story_id: "st1".to_owned(),
            source: PullRequestSource::Opened,
            first_ms: Some(50_000),
            moved_from: None,
        }
    );

    assert_rule_2_linked_cases(&known, created);
    assert_rule_3_precedence_cases(&known, created);
}

#[test]
fn rule_5_step_attachment_table() {
    let one_working = vec![
        StoryStep {
            text: "Plan".to_owned(),
            mark: StoryStepMark::Done,
            note: None,
        },
        StoryStep {
            text: "  Build   The  API ".to_owned(),
            mark: StoryStepMark::Working,
            note: None,
        },
    ];
    let two_working = vec![
        StoryStep {
            text: "Step A".to_owned(),
            mark: StoryStepMark::Working,
            note: None,
        },
        StoryStep {
            text: "Step B".to_owned(),
            mark: StoryStepMark::Working,
            note: None,
        },
    ];
    let none_working = vec![StoryStep {
        text: "Step A".to_owned(),
        mark: StoryStepMark::Done,
        note: None,
    }];

    let join_ms = 1_000_000_i64;
    assert_eq!(
        pick_step_for_pr(&one_working, Some(join_ms - STEP_PR_MAX_AGE_MS), join_ms).as_deref(),
        Some("build the api"),
        "at exact 10-minute boundary with one working step"
    );
    assert_eq!(
        pick_step_for_pr(&one_working, Some(join_ms - STEP_PR_MAX_AGE_MS - 1), join_ms),
        None,
        "older than 10 minutes gets no step"
    );
    assert_eq!(
        pick_step_for_pr(&one_working, None, join_ms),
        None,
        "missing first_seen_at_ms gets no step"
    );
    assert_eq!(
        pick_step_for_pr(&two_working, Some(join_ms - 1_000), join_ms),
        None,
        "two working steps gets no step"
    );
    assert_eq!(
        pick_step_for_pr(&none_working, Some(join_ms - 1_000), join_ms),
        None,
        "no working step gets no step"
    );
}

fn make_story_pr(
    number: u64,
    step_key: Option<&str>,
    title: &str,
    state: StoryPullRequestState,
    finished_ms: i64,
) -> StoryPullRequest {
    StoryPullRequest {
        story_id: "st1".to_owned(),
        repository: "example/board".to_owned(),
        number,
        source: PullRequestSource::Opened,
        step_key: step_key.map(str::to_owned),
        first_ms: Some(1_100),
        title: title.to_owned(),
        branch: format!("feat/pr-{number}"),
        state,
        created_ms: Some(1_050),
        updated_ms: Some(finished_ms),
        finished_ms: Some(finished_ms),
        has_film: MediaPresence::Unknown,
        has_picture: MediaPresence::Unknown,
    }
}

fn assert_piece_bound_evicts_oldest(next_piece_id: &mut impl FnMut() -> String) {
    let many_existing: Vec<StoryPiece> = (0..(MAX_STORY_PIECES + 5))
        .map(|i| StoryPiece {
            id: format!("old-{i:03}"),
            story_id: "st1".to_owned(),
            kind: StoryPieceKind::Step,
            step_key: Some(format!("old-{i}")),
            repository: None,
            number: None,
            show_key: None,
            title: format!("Old {i}"),
            finished_ms: i64::try_from(i).unwrap_or(0) * 10,
            tokens: None,
            position: 0,
        })
        .collect();
    let bounded = reconcile_story_steps_and_pieces(
        &ReconcilePiecesInput {
            story_id: "st1",
            plan: &[],
            pull_requests: &[],
            shows: &[],
            existing_steps: &[],
            existing_pieces: &many_existing,
            story_total: None,
            now_ms: 9_000,
            refresh_same_pass_tokens: false,
        },
        &mut *next_piece_id,
    );
    assert_eq!(bounded.pieces.len(), MAX_STORY_PIECES);
    assert_eq!(bounded.pieces[0].finished_ms, 50, "oldest 5 pieces were evicted");

    let in_plan = reconcile_story_steps_and_pieces(
        &ReconcilePiecesInput {
            story_id: "st1",
            plan: &[StoryStep {
                text: "Old-0".to_owned(),
                mark: StoryStepMark::Done,
                note: None,
            }],
            pull_requests: &[],
            shows: &[],
            existing_steps: &[],
            existing_pieces: &many_existing,
            story_total: None,
            now_ms: 9_000,
            refresh_same_pass_tokens: false,
        },
        next_piece_id,
    );
    assert_eq!(in_plan.pieces.len(), MAX_STORY_PIECES);
    assert_eq!(in_plan.pieces[0].id, "old-000", "the piece of a step in the plan stays");
    assert_eq!(in_plan.pieces[0].finished_ms, 0);
    assert_eq!(in_plan.pieces[1].finished_ms, 60, "the next 5 oldest left");
    assert!(!in_plan.has_new_piece);
}

#[test]
fn rule_6_pieces_table() {
    assert_eq!(normalize_step_key("  Fix\t  the   Board\n "), "fix the board");

    let mut next_id = 0_u32;
    let mut next_piece_id = || {
        next_id += 1;
        format!("piece-{next_id:02}")
    };

    let step = |text: &str, mark: StoryStepMark| StoryStep {
        text: text.to_owned(),
        mark,
        note: None,
    };
    let plan = vec![
        step("Read code", StoryStepMark::Done),
        step("  READ   CODE ", StoryStepMark::Done),
        step("Write patch", StoryStepMark::Done),
        step("Run tests", StoryStepMark::Working),
    ];
    let first = reconcile_story_steps_and_pieces(
        &ReconcilePiecesInput {
            story_id: "st1",
            plan: &plan,
            pull_requests: &[],
            shows: &[],
            existing_steps: &[],
            existing_pieces: &[],
            story_total: None,
            now_ms: 1_000,
            refresh_same_pass_tokens: false,
        },
        &mut next_piece_id,
    );
    assert!(first.has_new_piece);
    let titles: Vec<&str> = first.pieces.iter().map(|p| p.title.as_str()).collect();
    assert_eq!(
        titles,
        ["Read code", "Write patch"],
        "duplicate step key makes no second piece"
    );
    assert_eq!(
        (first.pieces[0].finished_ms, first.pieces[1].finished_ms),
        (1_000, 1_000)
    );
    let kept_id = first.pieces[0].id.clone();

    let updated_plan = vec![step("Write patch", StoryStepMark::Working)];
    let prs = vec![
        make_story_pr(1, None, "Ship independent fix", StoryPullRequestState::Merged, 1_500),
        make_story_pr(
            2,
            Some("read code"),
            "Belongs to step",
            StoryPullRequestState::Merged,
            1_600,
        ),
        make_story_pr(3, None, "Closed without merge", StoryPullRequestState::Closed, 1_700),
    ];
    let second = reconcile_story_steps_and_pieces(
        &ReconcilePiecesInput {
            story_id: "st1",
            plan: &updated_plan,
            pull_requests: &prs,
            shows: &[],
            existing_steps: &first.steps,
            existing_pieces: &first.pieces,
            story_total: None,
            now_ms: 2_000,
            refresh_same_pass_tokens: false,
        },
        &mut next_piece_id,
    );
    assert_eq!(second.pieces.len(), 2);
    assert_eq!(
        second.pieces[0].id, kept_id,
        "step piece that left plan keeps its random ID"
    );
    assert_eq!(second.pieces[0].kind, StoryPieceKind::Step);
    assert_eq!(second.pieces[1].kind, StoryPieceKind::PullRequest);
    assert_eq!(second.pieces[1].title, "Ship independent fix");
    assert_eq!(second.pieces[1].finished_ms, 1_500);

    assert_piece_bound_evicts_oldest(&mut next_piece_id);
}

#[test]
fn rule_7_story_tokens_table() {
    // Unknown row is None, never zero.
    let unknown = SessionTokenState::default();
    assert_eq!(session_row_tokens(&unknown), None);
    assert_eq!(story_tokens_from_sessions(&[unknown]), None);

    // First story starts at zero.
    let s1 = advance_session_tokens(unknown, Some(tok(100, 200, 300, 400)), true, true, None);
    assert_eq!(session_row_tokens(&s1), Some(tok(100, 200, 300, 400)));
    assert_eq!(
        story_tokens_from_sessions(&[s1]),
        Some(StoryTokens {
            totals: tok(100, 200, 300, 400),
            complete: true,
        })
    );

    // Total goes down (compaction/new file): keeps sum so far and starts a new segment.
    let after_drop = advance_session_tokens(s1, Some(tok(20, 10, 50, 30)), true, true, None);
    assert_eq!(
        session_row_tokens(&after_drop),
        Some(tok(100, 200, 300, 400)),
        "sum so far is kept when total goes down"
    );
    let after_growth = advance_session_tokens(after_drop, Some(tok(70, 40, 150, 80)), true, true, None);
    assert_eq!(
        session_row_tokens(&after_growth),
        Some(tok(150, 230, 400, 450)),
        "growth after new start adds onto kept sum"
    );

    // Second story of same session starts at previous story's newest.
    let s2 = advance_session_tokens(
        SessionTokenState::default(),
        Some(tok(100, 60, 200, 110)),
        false,
        false,
        after_growth.newest,
    );
    assert_eq!(session_row_tokens(&s2), Some(tok(30, 20, 50, 30)));
    assert_eq!(
        story_tokens_from_sessions(&[s2]),
        Some(StoryTokens {
            totals: tok(30, 20, 50, 30),
            complete: false,
        })
    );

    // Reopening story 1 after story 2 commits story 1's segment and rebases to story 2's newest.
    let s1_rebased = rebase_reopened_session_tokens(after_growth, s2.newest);
    let s1_resumed = advance_session_tokens(s1_rebased, Some(tok(120, 70, 250, 130)), true, true, None);
    assert_eq!(
        session_row_tokens(&s1_resumed),
        Some(tok(170, 240, 450, 470)),
        "intervening story 2 tokens are not double-counted"
    );

    // Multi-session story sums both rows and is incomplete if any row is unknown/incomplete.
    let combined = story_tokens_from_sessions(&[s1_resumed, unknown]);
    assert_eq!(
        combined,
        Some(StoryTokens {
            totals: tok(170, 240, 450, 470),
            complete: false,
        })
    );
}

#[test]
fn rule_8_piece_tokens_table() {
    let mut seq = 0_u32;
    let mut next_piece_id = || {
        seq += 1;
        format!("p-{seq:02}")
    };

    // Step becomes working for the first time at total = 1000.
    let working = vec![StoryStep {
        text: "Build".to_owned(),
        mark: StoryStepMark::Working,
        note: None,
    }];
    let t0 = tok(100, 200, 500, 200);
    let r1 = reconcile_story_steps_and_pieces(
        &ReconcilePiecesInput {
            story_id: "st1",
            plan: &working,
            pull_requests: &[],
            shows: &[],
            existing_steps: &[],
            existing_pieces: &[],
            story_total: Some(t0),
            now_ms: 1_000,
            refresh_same_pass_tokens: false,
        },
        &mut next_piece_id,
    );
    assert_eq!(r1.steps.len(), 1);
    assert_eq!(r1.steps[0].started_tokens, Some(t0));

    // Step still working later at total = 1500: first start stays.
    let t_mid = tok(150, 250, 700, 400);
    let r2 = reconcile_story_steps_and_pieces(
        &ReconcilePiecesInput {
            story_id: "st1",
            plan: &working,
            pull_requests: &[],
            shows: &[],
            existing_steps: &r1.steps,
            existing_pieces: &r1.pieces,
            story_total: Some(t_mid),
            now_ms: 2_000,
            refresh_same_pass_tokens: false,
        },
        &mut next_piece_id,
    );
    assert_eq!(r2.steps[0].started_tokens, Some(t0));

    // Step becomes done at total = 2500 -> piece gets difference (2500 - 1000).
    let done = vec![StoryStep {
        text: "Build".to_owned(),
        mark: StoryStepMark::Done,
        note: None,
    }];
    let t_end = tok(300, 500, 1_200, 500);
    let r3 = reconcile_story_steps_and_pieces(
        &ReconcilePiecesInput {
            story_id: "st1",
            plan: &done,
            pull_requests: &[],
            shows: &[],
            existing_steps: &r2.steps,
            existing_pieces: &r2.pieces,
            story_total: Some(t_end),
            now_ms: 3_000,
            refresh_same_pass_tokens: false,
        },
        &mut next_piece_id,
    );
    assert_eq!(r3.pieces.len(), 1);
    assert_eq!(r3.pieces[0].tokens, Some(tok(200, 300, 700, 300)));

    // Unknown at start -> piece tokens are None (not known).
    let unknown_start = vec![StepStartRecord {
        step_key: "build".to_owned(),
        started_ms: 1_000,
        started_tokens: None,
    }];
    let r_unknown_start = reconcile_story_steps_and_pieces(
        &ReconcilePiecesInput {
            story_id: "st1",
            plan: &done,
            pull_requests: &[],
            shows: &[],
            existing_steps: &unknown_start,
            existing_pieces: &[],
            story_total: Some(t_end),
            now_ms: 3_000,
            refresh_same_pass_tokens: false,
        },
        &mut next_piece_id,
    );
    assert_eq!(r_unknown_start.pieces[0].tokens, None);

    // Unknown at finish -> piece tokens are None (not known).
    let r_unknown_end = reconcile_story_steps_and_pieces(
        &ReconcilePiecesInput {
            story_id: "st1",
            plan: &done,
            pull_requests: &[],
            shows: &[],
            existing_steps: &r2.steps,
            existing_pieces: &[],
            story_total: None,
            now_ms: 3_000,
            refresh_same_pass_tokens: false,
        },
        &mut next_piece_id,
    );
    assert_eq!(r_unknown_end.pieces[0].tokens, None);
}

#[test]
fn pr_eviction_drops_oldest_finished_first_then_oldest_unfinished() {
    let mk = |num: u64, state: StoryPullRequestState, first_ms: i64, finished_ms: Option<i64>| StoryPullRequest {
        story_id: "st1".to_owned(),
        repository: "example/board".to_owned(),
        number: num,
        source: PullRequestSource::Opened,
        step_key: None,
        first_ms: Some(first_ms),
        title: format!("PR {num}"),
        branch: String::new(),
        state,
        created_ms: None,
        updated_ms: finished_ms.or(Some(first_ms)),
        finished_ms,
        has_film: MediaPresence::Unknown,
        has_picture: MediaPresence::Unknown,
    };
    let prs = vec![
        mk(1, StoryPullRequestState::Open, 100, None),
        mk(2, StoryPullRequestState::Merged, 200, Some(300)),
        mk(3, StoryPullRequestState::Closed, 150, Some(250)),
        mk(4, StoryPullRequestState::Open, 50, None),
    ];
    let evicted = select_evicted_story_prs(&prs, 2);
    assert_eq!(
        evicted,
        vec![("example/board".to_owned(), 3), ("example/board".to_owned(), 2)]
    );
    let evicted_three = select_evicted_story_prs(&prs, 1);
    assert_eq!(
        evicted_three,
        vec![
            ("example/board".to_owned(), 3),
            ("example/board".to_owned(), 2),
            ("example/board".to_owned(), 4),
        ]
    );
}
