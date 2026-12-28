use horizon_sync_protocol::{
    Attention as ProtoAttention, MAX_STORY_AGENTS, MAX_STORY_HELPERS, MAX_STORY_LOOSE_AGENTS, MAX_STORY_PIECES,
    MAX_STORY_PULL_REQUESTS, MAX_STORY_STEPS, PanelKind as ProtoPanelKind, PullRequestChecks, PullRequestMerge,
    PullRequestReview, PullRequestState as ProtoPullRequestState, StoryHelperState as ProtoStoryHelperState,
    StoryPieceKind as ProtoStoryPieceKind, StoryPullRequestMatch, StoryState as ProtoStoryState,
    StoryStepMark as ProtoStoryStepMark,
};

use crate::PanelKind;
use crate::agent_work::{HelperState, PullRequestSource, RepositoryName, TokenTotals};

use super::super::{
    FilmKeyMap, KnownPullRequest, LiveHelperFacts, LivePanelFacts, MediaPresence, PullRequestPresentFacts,
    RevisionCounter, Story, StoryPiece, StoryPieceKind, StoryPullRequest, StoryPullRequestState, StorySession,
    StoryState, StoryStep, StoryStepMark, StoryTokens, build_story_snapshot, build_story_snapshot_with_keys,
};
use super::sample_story;

fn live_panel(panel: &str, session_id: &str, attention: ProtoAttention) -> LivePanelFacts {
    LivePanelFacts {
        panel: panel.to_owned(),
        name: format!("Panel {panel}"),
        kind: PanelKind::Claude,
        session_id: session_id.to_owned(),
        attention,
        context_tokens: 42_000,
        model: "claude-sonnet-4-6".to_owned(),
        effort: "high".to_owned(),
        helpers: vec![
            LiveHelperFacts {
                name: "Builder".to_owned(),
                model: "claude-haiku-4-5".to_owned(),
                state: HelperState::Running,
                last_activity_ms: 9_000,
                tokens: Some(TokenTotals {
                    input: 100,
                    cache_write: 20,
                    cache_read: 300,
                    output: 40,
                }),
            },
            LiveHelperFacts {
                name: "Unknown tokens helper".to_owned(),
                model: String::new(),
                state: HelperState::Unknown,
                last_activity_ms: 8_500,
                tokens: None,
            },
        ],
        helpers_complete: true,
        updated_ms: 120_000,
    }
}

fn full_story_prs_and_pieces(story_id: &str) -> (Vec<StoryPullRequest>, Vec<StoryPiece>) {
    let prs = vec![
        StoryPullRequest {
            story_id: story_id.to_owned(),
            repository: "example/board".to_owned(),
            number: 14,
            source: PullRequestSource::Opened,
            step_key: Some("wire feed".to_owned()),
            first_ms: Some(2_100),
            title: "Add feed".to_owned(),
            branch: "feat/feed".to_owned(),
            state: StoryPullRequestState::Unknown,
            created_ms: Some(2_050),
            updated_ms: Some(2_150),
            finished_ms: None,
            has_film: MediaPresence::Unknown,
            has_picture: MediaPresence::Unknown,
        },
        StoryPullRequest {
            story_id: story_id.to_owned(),
            repository: "example/board".to_owned(),
            number: 15,
            source: PullRequestSource::Linked,
            step_key: None,
            first_ms: Some(2_200),
            title: "Merged helper PR".to_owned(),
            branch: "feat/helper".to_owned(),
            state: StoryPullRequestState::Merged,
            created_ms: Some(2_150),
            updated_ms: Some(2_400),
            finished_ms: Some(2_400),
            has_film: MediaPresence::Unknown,
            has_picture: MediaPresence::Unknown,
        },
    ];
    let pieces = vec![
        StoryPiece {
            id: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
            story_id: story_id.to_owned(),
            kind: StoryPieceKind::Step,
            step_key: Some("wire feed".to_owned()),
            repository: None,
            number: None,
            show_key: None,
            title: "Wire feed".to_owned(),
            finished_ms: 2_300,
            tokens: Some(TokenTotals {
                input: 500,
                cache_write: 50,
                cache_read: 1_000,
                output: 100,
            }),
            position: 0,
        },
        StoryPiece {
            id: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_owned(),
            story_id: story_id.to_owned(),
            kind: StoryPieceKind::PullRequest,
            step_key: None,
            repository: Some("example/board".to_owned()),
            number: Some(15),
            show_key: None,
            title: "Merged helper PR".to_owned(),
            finished_ms: 2_400,
            tokens: None,
            position: 1000,
        },
    ];
    (prs, pieces)
}

fn full_story_fixture() -> Story {
    let mut story = sample_story(
        "0123456789abcdef0123456789abcdef",
        Some("stories-home"),
        "panel-live",
        "claude",
        "sess-2",
        StoryState::Working,
        "First line\nSecond line",
    );
    story.folder = "/home/person/work/example-board".to_owned();
    story.next = Some("Run tests".to_owned());
    story.waits = Some("Waiting on check".to_owned());
    story.plan = vec![
        StoryStep {
            text: "Wire feed".to_owned(),
            mark: StoryStepMark::Done,
            note: None,
        },
        StoryStep {
            text: "Verify checks".to_owned(),
            mark: StoryStepMark::None,
            note: Some("Pending run".to_owned()),
        },
    ];
    story.sessions = vec![
        StorySession {
            story_id: story.id.clone(),
            agent: "codex".to_owned(),
            session_id: "sess-1".to_owned(),
            panel: "panel-closed".to_owned(),
            first_ms: 1_000,
            last_ms: 1_500,
            ended_ms: Some(1_600),
            tokens: None,
            lane_slug: None,
        },
        StorySession {
            story_id: story.id.clone(),
            agent: "claude".to_owned(),
            session_id: "sess-2".to_owned(),
            panel: "panel-live".to_owned(),
            first_ms: 2_000,
            last_ms: 2_500,
            ended_ms: None,
            tokens: Some(StoryTokens {
                totals: TokenTotals {
                    input: 1_000,
                    cache_write: 200,
                    cache_read: 5_000,
                    output: 400,
                },
                complete: true,
            }),
            lane_slug: None,
        },
    ];
    let (prs, pieces) = full_story_prs_and_pieces(&story.id);
    story.pull_requests = prs;
    story.pieces = pieces;
    story.tokens = Some(StoryTokens {
        totals: TokenTotals {
            input: 1_000,
            cache_write: 200,
            cache_read: 5_000,
            output: 400,
        },
        complete: true,
    });
    story
}

fn merged_helper_pull_request() -> KnownPullRequest {
    KnownPullRequest {
        repository: RepositoryName::parse("Example/Board").expect("repo"),
        number: 15,
        title: "Merged helper PR".to_owned(),
        branch: "feat/helper".to_owned(),
        state: StoryPullRequestState::Merged,
        created_ms: Some(2_150),
        updated_ms: Some(2_400),
        finished_ms: Some(2_400),
        present: PullRequestPresentFacts {
            checks: PullRequestChecks::Passing,
            review: PullRequestReview::Approved,
            merge: PullRequestMerge::None,
            summary: "Shows the helper".to_owned(),
            has_picture: true,
            has_film: MediaPresence::No,
        },
    }
}

#[test]
fn snapshot_maps_full_story_place_prs_pieces_tokens_live_facts_and_loose_agents() {
    let story = full_story_fixture();

    let live = vec![
        live_panel("panel-live", "sess-2", ProtoAttention::Working),
        LivePanelFacts {
            panel: "panel-loose".to_owned(),
            name: "Loose agent".to_owned(),
            kind: PanelKind::Codex,
            session_id: String::new(),
            attention: ProtoAttention::Idle,
            context_tokens: 0,
            model: String::new(),
            effort: String::new(),
            helpers: Vec::new(),
            helpers_complete: false,
            updated_ms: 180_000,
        },
    ];

    let known = [merged_helper_pull_request()];
    let snap = build_story_snapshot(&[story], &live, &known, 77);
    assert_eq!(snap.revision, 77);
    assert_eq!(snap.rows.len(), 1);
    let row = &snap.rows[0];
    assert_eq!(row.place, "example-board", "full folder path must never cross the wire");
    assert!(!row.place.contains('/'));
    assert_eq!(row.words, "First line\nSecond line");
    assert_eq!(row.state(), ProtoStoryState::Working);

    assert_eq!(row.steps.len(), 2);
    assert_eq!(row.steps[0].mark(), ProtoStoryStepMark::Done);
    assert_eq!(row.steps[1].mark(), ProtoStoryStepMark::Open);
    assert_eq!(row.steps[1].waits, "Pending run");

    assert_eq!(row.pieces.len(), 2);
    assert_eq!(row.pieces[0].kind(), ProtoStoryPieceKind::Unspecified);
    assert!(row.pieces[0].film.is_none());
    assert_eq!(row.pieces[0].pr_keys, vec!["example/board#14"]);
    assert_eq!(
        row.pieces[0].tokens.as_ref().map(|t| (t.known, t.input)),
        Some((true, 500))
    );
    assert_eq!(row.pieces[1].kind(), ProtoStoryPieceKind::Unspecified);
    assert_eq!(row.pieces[1].pr_keys, vec!["example/board#15"]);
    assert_eq!(row.pieces[1].tokens.as_ref().map(|t| t.known), Some(false));

    assert_eq!(row.prs.len(), 2);
    assert_eq!(row.prs[0].match_kind(), StoryPullRequestMatch::Opened);
    assert_eq!(row.prs[0].piece_id, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    let pr0 = row.prs[0].row.as_ref().expect("pr0 row");
    assert_eq!(
        pr0.state(),
        ProtoPullRequestState::Unspecified,
        "a state that is not known must not read as open"
    );
    assert_eq!(pr0.finished_ms, 0);
    assert!(!pr0.has_picture);
    assert_eq!(pr0.checks(), PullRequestChecks::None);
    assert_eq!(row.prs[1].match_kind(), StoryPullRequestMatch::Linked);
    assert_eq!(row.prs[1].piece_id, "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
    let pr1 = row.prs[1].row.as_ref().expect("pr1 row");
    assert_eq!(pr1.state(), ProtoPullRequestState::Merged);
    assert_eq!(pr1.finished_ms, 2_400);
    assert!(pr1.has_picture, "the picture fact comes from the GitHub list");
    assert_eq!(pr1.summary, "Shows the helper");
    assert_eq!(pr1.checks(), PullRequestChecks::Passing);
    assert_eq!(pr1.review(), PullRequestReview::Approved);

    assert_full_story_agents_and_loose(row, &snap);
}

fn assert_full_story_agents_and_loose(row: &horizon_sync_protocol::StoryRow, snap: &super::super::feed::StorySnapshot) {
    let loose = &snap.loose;
    assert_eq!(row.agents.len(), 2);
    assert!(!row.agents[0].is_live && row.agents[0].panel_id.is_empty());
    assert_eq!(row.agents[0].agent(), ProtoPanelKind::Codex);
    assert_eq!(row.agents[0].ended_ms, 1_600);
    assert_eq!(row.agents[0].tokens.as_ref().map(|t| t.known), Some(false));

    assert!(row.agents[1].is_live && row.agents[1].panel_id == "panel-live");
    assert_eq!(row.agents[1].agent(), ProtoPanelKind::Claude);
    assert_eq!(row.agents[1].model, "claude-sonnet-4-6");
    assert_eq!(row.agents[1].effort, "high");
    assert_eq!(row.agents[1].context_tokens, 42_000);
    assert_eq!(
        row.agents[1].tokens.as_ref().map(|t| (t.known, t.input)),
        Some((true, 1_000))
    );
    assert_eq!(row.agents[1].helpers.len(), 2);
    assert_eq!(row.agents[1].helpers[0].state(), ProtoStoryHelperState::Running);
    assert_eq!(
        row.agents[1].helpers[0].tokens.as_ref().map(|t| (t.known, t.input)),
        Some((true, 100))
    );
    assert_eq!(row.agents[1].helpers[1].tokens.as_ref().map(|t| t.known), Some(false));

    assert_eq!(loose.len(), 1);
    assert_eq!(loose[0].panel_id, "panel-loose");
    assert_eq!(loose[0].name, "Loose agent");
    assert_eq!(loose[0].agent(), ProtoPanelKind::Codex);
    assert_eq!(loose[0].updated_ms, 180_000);
}

#[test]
fn live_needs_you_overrides_working_lane_state_but_ended_agent_does_not() {
    let working_live = sample_story(
        "11111111111111111111111111111111",
        Some("live-story"),
        "panel-a",
        "claude",
        "sess-a",
        StoryState::Working,
        "Work",
    );
    let mut working_ended = sample_story(
        "22222222222222222222222222222222",
        Some("ended-story"),
        "panel-b",
        "claude",
        "sess-b",
        StoryState::Working,
        "Ended work",
    );
    working_ended.sessions[0].ended_ms = Some(2_000);

    let live = vec![
        live_panel("panel-a", "sess-a", ProtoAttention::NeedsYou),
        live_panel("panel-b", "sess-b", ProtoAttention::NeedsYou),
    ];

    let snap = build_story_snapshot(&[working_live, working_ended], &live, &[], 9);
    assert_eq!(snap.rows.len(), 2);
    assert_eq!(
        snap.rows[0].state(),
        ProtoStoryState::NeedsYou,
        "live agent needing the person must override working lane state"
    );
    assert_eq!(
        snap.rows[1].state(),
        ProtoStoryState::Working,
        "ended agent must not override stored state"
    );
}

fn oversized_story_fixture() -> Story {
    let mut story = sample_story(
        "33333333333333333333333333333333",
        Some("bounded"),
        "panel-0",
        "claude",
        "sess-0",
        StoryState::Working,
        "Big story",
    );
    story.plan = (0..25)
        .map(|i| StoryStep {
            text: format!("Step {i}"),
            mark: StoryStepMark::None,
            note: None,
        })
        .collect();
    story.pieces = (0_i64..80)
        .map(|i| StoryPiece {
            id: format!("{i:032x}"),
            story_id: story.id.clone(),
            kind: StoryPieceKind::Step,
            step_key: Some(format!("step {i}")),
            repository: None,
            number: None,
            show_key: None,
            title: format!("Piece {i}"),
            finished_ms: 1_000 + i,
            tokens: None,
            position: i,
        })
        .collect();
    story.pull_requests = (0_u64..80)
        .map(|i| StoryPullRequest {
            story_id: story.id.clone(),
            repository: "example/board".to_owned(),
            number: i + 1,
            source: PullRequestSource::Opened,
            step_key: None,
            first_ms: Some(1_000),
            title: format!("PR {i}"),
            branch: "feat/x".to_owned(),
            state: StoryPullRequestState::Open,
            created_ms: Some(900),
            updated_ms: Some(1_000),
            finished_ms: None,
            has_film: MediaPresence::Unknown,
            has_picture: MediaPresence::Unknown,
        })
        .collect();
    story.sessions = (0_i64..24)
        .map(|i| StorySession {
            story_id: story.id.clone(),
            agent: "claude".to_owned(),
            session_id: format!("sess-{i}"),
            panel: format!("panel-{i}"),
            first_ms: 1_000 + i,
            last_ms: 2_000 + i,
            ended_ms: (i != 23).then_some(2_000),
            tokens: None,
            lane_slug: None,
        })
        .collect();
    story
}

#[test]
fn snapshot_respects_protocol_list_bounds_without_rejecting_story() {
    let story = oversized_story_fixture();

    let mut live_many_helpers = live_panel("panel-23", "sess-23", ProtoAttention::Working);
    live_many_helpers.helpers = (0..50)
        .map(|i| LiveHelperFacts {
            name: format!("Helper {i}"),
            model: "claude-haiku-4-5".to_owned(),
            state: HelperState::Running,
            last_activity_ms: 3_000,
            tokens: None,
        })
        .collect();

    let mut all_live = vec![live_many_helpers];
    for i in 0_u64..80 {
        all_live.push(LivePanelFacts {
            panel: format!("loose-{i:03}"),
            name: format!("Loose {i}"),
            kind: PanelKind::Codex,
            session_id: String::new(),
            attention: ProtoAttention::Idle,
            context_tokens: 0,
            model: String::new(),
            effort: String::new(),
            helpers: Vec::new(),
            helpers_complete: false,
            updated_ms: 1_000 + i,
        });
    }

    let snap = build_story_snapshot(&[story], &all_live, &[], 1);
    assert_eq!(snap.rows.len(), 1);
    let row = &snap.rows[0];
    assert_eq!(row.steps.len(), MAX_STORY_STEPS);
    assert_eq!(row.pieces.len(), MAX_STORY_PIECES);
    assert_eq!(row.prs.len(), MAX_STORY_PULL_REQUESTS);
    assert_eq!(row.agents.len(), MAX_STORY_AGENTS);
    assert!(
        row.agents.iter().any(|a| a.is_live && a.panel_id == "panel-23"),
        "live session must be kept when bounding agents"
    );
    let total_helpers: usize = row.agents.iter().map(|a| a.helpers.len()).sum();
    assert_eq!(total_helpers, MAX_STORY_HELPERS);
    assert_eq!(snap.loose.len(), MAX_STORY_LOOSE_AGENTS);
    assert_eq!(row.tokens.as_ref().map(|t| t.known), Some(false));
}

#[test]
fn revision_counter_uses_distinct_63_bit_start_values_per_process_and_never_zero() {
    let mut process_a = RevisionCounter::from_seed(0x8000_0000_0000_1000);
    let mut process_b = RevisionCounter::from_seed(0x0000_0000_0005_9000);
    assert_ne!(process_a.start(), process_b.start());
    assert!(i64::try_from(process_a.start()).is_ok());
    assert!(i64::try_from(process_b.start()).is_ok());

    let a1 = process_a.next_revision();
    let a2 = process_a.next_revision();
    let b1 = process_b.next_revision();
    assert_eq!(a2, a1 + 1);
    assert_ne!(a1, b1);

    let mut wrap = RevisionCounter::from_seed(0x7fff_ffff_ffff_ffff);
    let wrapped = wrap.next_revision();
    assert_ne!(wrapped, 0, "revision must never be zero");
    assert!(i64::try_from(wrapped).is_ok());
}

#[test]
fn a_merge_state_of_another_pull_request_state_does_not_remove_the_row() {
    let mut story = full_story_fixture();
    story.pull_requests[1].state = StoryPullRequestState::Closed;
    let known = [KnownPullRequest {
        repository: RepositoryName::parse("example/board").expect("repo"),
        number: 15,
        title: String::new(),
        branch: String::new(),
        state: StoryPullRequestState::Open,
        created_ms: None,
        updated_ms: None,
        finished_ms: None,
        present: PullRequestPresentFacts {
            merge: PullRequestMerge::Ready,
            has_picture: true,
            ..PullRequestPresentFacts::default()
        },
    }];

    let snap = build_story_snapshot(&[story], &[], &known, 1);
    let pr = snap.rows[0].prs[1].row.as_ref().expect("row stays");
    assert_eq!(pr.state(), ProtoPullRequestState::Closed);
    assert_eq!(pr.merge(), PullRequestMerge::None);
    assert!(pr.has_picture);
}

#[test]
fn snapshot_fills_piece_film_key_and_falls_back_to_store_media_presence() {
    let mut story = full_story_fixture();
    story.pull_requests[0].has_film = MediaPresence::Yes;
    story.pull_requests[0].has_picture = MediaPresence::Yes;
    story.pull_requests[1].has_film = MediaPresence::No;
    story.pull_requests[1].has_picture = MediaPresence::Yes;

    // Empty GitHub list (for example right after restart): store flags drive piece.film and has_picture.
    let mut keys = FilmKeyMap::new();
    let first = build_story_snapshot_with_keys(&[story.clone()], &[], &[], &mut keys);
    let piece0 = &first.rows[0].pieces[0];
    let film0 = piece0.film.as_ref().expect("step piece inherits PR film");
    assert_eq!(film0.key.len(), 32);
    assert!(!film0.has_closed);
    assert!(!film0.has_open);
    assert_eq!(piece0.kind(), ProtoStoryPieceKind::Film);
    assert!(first.film_sources.contains_key(&film0.key));
    assert!(first.rows[0].pieces[1].film.is_none());
    assert!(first.rows[0].prs[0].row.as_ref().expect("pr0").has_picture);
    assert!(first.rows[0].prs[1].row.as_ref().expect("pr1").has_picture);

    // Same FilmKeyMap preserves the key across rebuilds.
    let second = build_story_snapshot_with_keys(&[story.clone()], &[], &[], &mut keys);
    assert_eq!(second.rows[0].pieces[0].film.as_ref().expect("film").key, film0.key);

    // A fresh FilmKeyMap (restarted home) mints a different random key.
    let mut restarted_keys = FilmKeyMap::new();
    let restarted = build_story_snapshot_with_keys(&[story.clone()], &[], &[], &mut restarted_keys);
    assert_ne!(restarted.rows[0].pieces[0].film.as_ref().expect("film").key, film0.key);

    // A GitHub list that knows more overrides the stored values for has_picture and has_film.
    let known = [KnownPullRequest {
        repository: RepositoryName::parse("example/board").expect("repo"),
        number: 15,
        title: "Merged helper PR".to_owned(),
        branch: "feat/helper".to_owned(),
        state: StoryPullRequestState::Merged,
        created_ms: Some(2_150),
        updated_ms: Some(2_400),
        finished_ms: Some(2_400),
        present: PullRequestPresentFacts {
            has_picture: false,
            has_film: MediaPresence::Yes,
            ..PullRequestPresentFacts::default()
        },
    }];
    let with_list = build_story_snapshot_with_keys(&[story], &[], &known, &mut keys);
    assert!(!with_list.rows[0].prs[1].row.as_ref().expect("pr1").has_picture);
    assert!(with_list.rows[0].pieces[1].film.is_some());
}

#[test]
fn exited_panels_are_omitted_from_loose_agents_and_story_keeps_lane_state() {
    let story = sample_story(
        "44444444444444444444444444444444",
        Some("exited-check"),
        "panel-story",
        "claude",
        "sess-story",
        StoryState::Working,
        "Check exited panel handling",
    );
    let live = vec![
        live_panel("panel-story", "sess-story", ProtoAttention::Exited),
        live_panel("panel-loose-live", "", ProtoAttention::Idle),
        live_panel("panel-loose-exited", "", ProtoAttention::Exited),
    ];

    let snap = build_story_snapshot(&[story], &live, &[], 5);
    assert_eq!(snap.rows.len(), 1);
    assert_eq!(
        snap.rows[0].state(),
        ProtoStoryState::Working,
        "story row keeps the state of its lane when its panel exited"
    );
    let loose_ids: Vec<&str> = snap.loose.iter().map(|l| l.panel_id.as_str()).collect();
    assert_eq!(loose_ids, vec!["panel-loose-live"]);
}
