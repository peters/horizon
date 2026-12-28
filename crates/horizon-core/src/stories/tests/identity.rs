use crate::agent_work::sync_why::{AgentLaneMark, AgentLaneState};

use super::super::{
    PanelStoryFacts, Story, StoryDecision, StoryNoteRecord, StoryNoteState, StoryState, StoryStep, StoryStepMark,
    decide_story,
};
use super::{make_facts, make_lane, make_step, make_why, sample_story};

#[derive(Debug, PartialEq, Eq)]
enum ExpectedKind {
    NoChange,
    Create {
        slug: Option<&'static str>,
        words: &'static str,
        title: &'static str,
        state: StoryState,
        finished_ms: Option<i64>,
        end_other_stories: Vec<&'static str>,
    },
    Update {
        story_id: &'static str,
        slug: Option<&'static str>,
        words: &'static str,
        newest_words: &'static str,
        title: &'static str,
        state: StoryState,
        finished_ms: Option<i64>,
        content_changed: bool,
        updated_ms: i64,
        end_earlier: Vec<(&'static str, &'static str)>,
        end_other_stories: Vec<&'static str>,
    },
}

struct IdentityCase {
    name: &'static str,
    known: Vec<super::super::Story>,
    facts: super::super::PanelStoryFacts,
    expected: ExpectedKind,
}

fn cases_rules_1_and_2() -> Vec<IdentityCase> {
    let mut lane_alpha = make_lane("alpha", AgentLaneState::Working, "Build alpha");
    lane_alpha.steps = vec![
        make_step("Read code", AgentLaneMark::Done, ""),
        make_step("Write test", AgentLaneMark::Working, "in progress"),
    ];
    lane_alpha.next = "Run nextest".to_owned();

    vec![
        IdentityCase {
            name: "rule 1: no why gives no story",
            known: Vec::new(),
            facts: make_facts("panel-1", "claude", "sess-1", "/example/board", None, 2_000),
            expected: ExpectedKind::NoChange,
        },
        IdentityCase {
            name: "rule 1: empty ask and no lane gives no story",
            known: Vec::new(),
            facts: make_facts(
                "panel-1",
                "claude",
                "sess-1",
                "/example/board",
                Some(make_why("", "", None)),
                2_000,
            ),
            expected: ExpectedKind::NoChange,
        },
        IdentityCase {
            name: "rule 2: slugless session story adopts first lane",
            known: vec![sample_story(
                "s-1",
                None,
                "panel-1",
                "claude",
                "sess-1",
                StoryState::None,
                "Fix example/board\nExtra details",
            )],
            facts: make_facts(
                "panel-1",
                "claude",
                "sess-1",
                "/example/board",
                Some(make_why(
                    "Fix example/board\nExtra details",
                    "Fix example/board\nExtra details",
                    Some(lane_alpha),
                )),
                2_000,
            ),
            expected: ExpectedKind::Update {
                story_id: "s-1",
                slug: Some("alpha"),
                words: "Fix example/board\nExtra details",
                newest_words: "Fix example/board\nExtra details",
                title: "Build alpha",
                state: StoryState::Working,
                finished_ms: None,
                content_changed: true,
                updated_ms: 2_000,
                end_earlier: Vec::new(),
                end_other_stories: Vec::new(),
            },
        },
    ]
}

fn cases_rule_3() -> Vec<IdentityCase> {
    let lane_alpha_done = make_lane("alpha", AgentLaneState::Done, "Build alpha");
    let lane_alpha_reopened = make_lane("alpha", AgentLaneState::NeedsYou, "Build alpha");

    let mut finished_alpha = sample_story(
        "s-done",
        Some("alpha"),
        "panel-1",
        "claude",
        "sess-1",
        StoryState::Done,
        "Fix example/board",
    );
    finished_alpha.title = "Build alpha".to_owned();
    finished_alpha.finished_ms = Some(1_500);

    vec![
        IdentityCase {
            name: "rule 3: session story with same slug updates in place and sets finished_ms on done",
            known: vec![sample_story(
                "s-1",
                Some("alpha"),
                "panel-1",
                "claude",
                "sess-1",
                StoryState::Working,
                "Fix example/board",
            )],
            facts: make_facts(
                "panel-1",
                "claude",
                "sess-1",
                "/example/board",
                Some(make_why("Fix example/board", "Also check lint", Some(lane_alpha_done))),
                3_000,
            ),
            expected: ExpectedKind::Update {
                story_id: "s-1",
                slug: Some("alpha"),
                words: "Fix example/board",
                newest_words: "Also check lint",
                title: "Build alpha",
                state: StoryState::Done,
                finished_ms: Some(3_000),
                content_changed: true,
                updated_ms: 3_000,
                end_earlier: Vec::new(),
                end_other_stories: Vec::new(),
            },
        },
        IdentityCase {
            name: "rule 3: leaving done clears finished_ms",
            known: vec![finished_alpha],
            facts: make_facts(
                "panel-1",
                "claude",
                "sess-1",
                "/example/board",
                Some(make_why(
                    "Fix example/board",
                    "Fix example/board",
                    Some(lane_alpha_reopened),
                )),
                4_000,
            ),
            expected: ExpectedKind::Update {
                story_id: "s-done",
                slug: Some("alpha"),
                words: "Fix example/board",
                newest_words: "Fix example/board",
                title: "Build alpha",
                state: StoryState::NeedsYou,
                finished_ms: None,
                content_changed: true,
                updated_ms: 4_000,
                end_earlier: Vec::new(),
                end_other_stories: Vec::new(),
            },
        },
    ]
}

fn cases_rule_4() -> Vec<IdentityCase> {
    let lane_beta = make_lane("beta", AgentLaneState::Working, "Ship beta");

    vec![IdentityCase {
        name: "rule 4: slug change starts a new story with newest ask as words",
        known: vec![sample_story(
            "s-1",
            Some("alpha"),
            "panel-1",
            "claude",
            "sess-1",
            StoryState::Working,
            "First task on example/board",
        )],
        facts: make_facts(
            "panel-1",
            "claude",
            "sess-1",
            "/example/board",
            Some(make_why(
                "First task on example/board",
                "Second task for beta",
                Some(lane_beta),
            )),
            5_000,
        ),
        expected: ExpectedKind::Create {
            slug: Some("beta"),
            words: "Second task for beta",
            title: "Ship beta",
            state: StoryState::Working,
            finished_ms: None,
            end_other_stories: vec!["s-1"],
        },
    }]
}

fn cases_rules_5_and_6() -> Vec<IdentityCase> {
    let lane_alpha = make_lane("alpha", AgentLaneState::Working, "Build alpha");

    vec![
        IdentityCase {
            name: "rule 5: same panel and slug with new session joins story and ends earlier session",
            known: vec![sample_story(
                "s-1",
                Some("alpha"),
                "panel-1",
                "claude",
                "sess-1",
                StoryState::Working,
                "Fix example/board",
            )],
            facts: make_facts(
                "panel-1",
                "claude",
                "sess-2",
                "/example/board",
                Some(make_why(
                    "Fix example/board",
                    "Resume after clear",
                    Some(lane_alpha.clone()),
                )),
                6_000,
            ),
            expected: ExpectedKind::Update {
                story_id: "s-1",
                slug: Some("alpha"),
                words: "Fix example/board",
                newest_words: "Resume after clear",
                title: "Build alpha",
                state: StoryState::Working,
                finished_ms: None,
                content_changed: true,
                updated_ms: 6_000,
                end_earlier: vec![("claude", "sess-1")],
                end_other_stories: Vec::new(),
            },
        },
        IdentityCase {
            name: "rule 6: same slug in another panel never joins",
            known: vec![sample_story(
                "s-1",
                Some("alpha"),
                "panel-1",
                "claude",
                "sess-1",
                StoryState::Working,
                "Other panel ask",
            )],
            facts: make_facts(
                "panel-2",
                "claude",
                "sess-9",
                "/example/other",
                Some(make_why("Panel two ask", "Panel two ask", Some(lane_alpha))),
                7_000,
            ),
            expected: ExpectedKind::Create {
                slug: Some("alpha"),
                words: "Panel two ask",
                title: "Build alpha",
                state: StoryState::Working,
                finished_ms: None,
                end_other_stories: Vec::new(),
            },
        },
    ]
}

fn cases_rule_7_and_fallbacks() -> Vec<IdentityCase> {
    let lane_alpha_untitled = make_lane("alpha", AgentLaneState::Waits, "");

    vec![
        IdentityCase {
            name: "rule 7: gone lane changes nothing on a slugged story",
            known: vec![sample_story(
                "s-1",
                Some("alpha"),
                "panel-1",
                "claude",
                "sess-1",
                StoryState::Working,
                "Fix example/board",
            )],
            facts: make_facts(
                "panel-1",
                "claude",
                "sess-1",
                "/example/board",
                Some(make_why("Fix example/board", "Follow-up without lane", None)),
                8_000,
            ),
            expected: ExpectedKind::NoChange,
        },
        IdentityCase {
            name: "rule 7: empty AgentWhy changes nothing on an existing story",
            known: vec![sample_story(
                "s-1",
                Some("alpha"),
                "panel-1",
                "claude",
                "sess-1",
                StoryState::Working,
                "Fix example/board",
            )],
            facts: make_facts(
                "panel-1",
                "claude",
                "sess-1",
                "/example/board",
                Some(make_why("", "", None)),
                9_000,
            ),
            expected: ExpectedKind::NoChange,
        },
        IdentityCase {
            name: "title fallback: untitled lane uses first line of words",
            known: Vec::new(),
            facts: make_facts(
                "panel-1",
                "codex",
                "sess-3",
                "/example/board",
                Some(make_why(
                    "First line title\nSecond line detail",
                    "First line title\nSecond line detail",
                    Some(lane_alpha_untitled),
                )),
                10_000,
            ),
            expected: ExpectedKind::Create {
                slug: Some("alpha"),
                words: "First line title\nSecond line detail",
                title: "First line title",
                state: StoryState::Waits,
                finished_ms: None,
                end_other_stories: Vec::new(),
            },
        },
        IdentityCase {
            name: "slugless ask starts a story in state none",
            known: Vec::new(),
            facts: make_facts(
                "panel-1",
                "pi",
                "sess-4",
                "/example/board",
                Some(make_why("", "Line one\nLine two", None)),
                11_000,
            ),
            expected: ExpectedKind::Create {
                slug: None,
                words: "Line one\nLine two",
                title: "Line one",
                state: StoryState::None,
                finished_ms: None,
                end_other_stories: Vec::new(),
            },
        },
    ]
}

fn assert_case(case: &IdentityCase) {
    let decision = decide_story(&case.known, &case.facts);
    match (&decision, &case.expected) {
        (StoryDecision::NoChange, ExpectedKind::NoChange) => {}
        (
            StoryDecision::Create(created),
            ExpectedKind::Create {
                slug,
                words,
                title,
                state,
                finished_ms,
                end_other_stories,
            },
        ) => {
            assert_eq!(created.slug.as_deref(), *slug, "{}", case.name);
            assert_eq!(created.words, *words, "{}", case.name);
            assert_eq!(created.title, *title, "{}", case.name);
            assert_eq!(created.state, *state, "{}", case.name);
            assert_eq!(created.finished_ms, *finished_ms, "{}", case.name);
            let got_end_other: Vec<&str> = created.end_other_stories.iter().map(String::as_str).collect();
            assert_eq!(got_end_other, *end_other_stories, "{}", case.name);
        }
        (
            StoryDecision::Update(updated),
            ExpectedKind::Update {
                story_id,
                slug,
                words,
                newest_words,
                title,
                state,
                finished_ms,
                content_changed,
                updated_ms,
                end_earlier,
                end_other_stories,
            },
        ) => {
            assert_eq!(updated.story_id, *story_id, "{}", case.name);
            assert_eq!(updated.slug.as_deref(), *slug, "{}", case.name);
            assert_eq!(updated.words, *words, "{}", case.name);
            assert_eq!(updated.newest_words, *newest_words, "{}", case.name);
            assert_eq!(updated.title, *title, "{}", case.name);
            assert_eq!(updated.state, *state, "{}", case.name);
            assert_eq!(updated.finished_ms, *finished_ms, "{}", case.name);
            assert_eq!(updated.content_changed, *content_changed, "{}", case.name);
            assert_eq!(updated.updated_ms, *updated_ms, "{}", case.name);
            let got_end: Vec<(&str, &str)> = updated
                .end_earlier_sessions
                .iter()
                .map(|(a, s)| (a.as_str(), s.as_str()))
                .collect();
            assert_eq!(got_end, *end_earlier, "{}", case.name);
            let got_end_other: Vec<&str> = updated.end_other_stories.iter().map(String::as_str).collect();
            assert_eq!(got_end_other, *end_other_stories, "{}", case.name);
        }
        _ => panic!("case '{}' got {:?}, expected {:?}", case.name, decision, case.expected),
    }
}

#[test]
fn identity_table_covers_every_rule() {
    for case in cases_rules_1_and_2()
        .into_iter()
        .chain(cases_rule_3())
        .chain(cases_rule_4())
        .chain(cases_rules_5_and_6())
        .chain(cases_rule_7_and_fallbacks())
    {
        assert_case(&case);
    }
}

#[test]
fn rule_2_preserves_plan_steps_and_marks() {
    let mut lane = make_lane("alpha", AgentLaneState::Working, "Build alpha");
    lane.steps = vec![
        make_step("Read", AgentLaneMark::Done, ""),
        make_step("Review", AgentLaneMark::Waits, "your yes"),
    ];
    let existing = sample_story(
        "s-1",
        None,
        "panel-1",
        "claude",
        "sess-1",
        StoryState::None,
        "Fix example/board",
    );
    let facts = make_facts(
        "panel-1",
        "claude",
        "sess-1",
        "/example/board",
        Some(make_why("Fix example/board", "Fix example/board", Some(lane))),
        2_000,
    );
    let StoryDecision::Update(update) = decide_story(&[existing], &facts) else {
        panic!("expected update");
    };
    assert_eq!(
        update.plan,
        vec![
            StoryStep {
                text: "Read".to_owned(),
                mark: StoryStepMark::Done,
                note: None,
            },
            StoryStep {
                text: "Review".to_owned(),
                mark: StoryStepMark::Waits,
                note: Some("your yes".to_owned()),
            },
        ]
    );
}

#[test]
fn equal_facts_produce_no_change() {
    let mut existing = sample_story(
        "s-1",
        Some("alpha"),
        "panel-1",
        "claude",
        "sess-1",
        StoryState::Working,
        "Fix example/board",
    );
    existing.title = "Build alpha".to_owned();
    let lane = make_lane("alpha", AgentLaneState::Working, "Build alpha");
    let facts = make_facts(
        "panel-1",
        "claude",
        "sess-1",
        "/example/board",
        Some(make_why("Fix example/board", "Fix example/board", Some(lane))),
        9_999,
    );
    assert_eq!(decide_story(&[existing], &facts), StoryDecision::NoChange);
}

#[test]
fn empty_session_id_returns_no_change() {
    let lane = make_lane("alpha", AgentLaneState::Working, "Build alpha");
    for session_id in ["", "   \t\n"] {
        let with_lane = make_facts(
            "panel-1",
            "claude",
            session_id,
            "/example/board",
            Some(make_why("Fix example/board", "Fix example/board", Some(lane.clone()))),
            2_000,
        );
        assert_eq!(decide_story(&[], &with_lane), StoryDecision::NoChange);

        let ask_only = make_facts(
            "panel-1",
            "claude",
            session_id,
            "/example/board",
            Some(make_why("Fix example/board", "Fix example/board", None)),
            2_000,
        );
        assert_eq!(decide_story(&[], &ask_only), StoryDecision::NoChange);
    }
}

#[test]
fn reopening_or_attaching_session_without_content_change_keeps_updated_ms() {
    let mut ended_alpha = sample_story(
        "s-1",
        Some("alpha"),
        "panel-1",
        "claude",
        "sess-1",
        StoryState::Working,
        "Fix example/board",
    );
    ended_alpha.title = "Build alpha".to_owned();
    ended_alpha.sessions[0].ended_ms = Some(1_000);

    let lane = make_lane("alpha", AgentLaneState::Working, "Build alpha");
    let reopen_facts = make_facts(
        "panel-1",
        "claude",
        "sess-1",
        "/example/board",
        Some(make_why("Fix example/board", "Fix example/board", Some(lane.clone()))),
        5_000,
    );
    let StoryDecision::Update(reopen) = decide_story(std::slice::from_ref(&ended_alpha), &reopen_facts) else {
        panic!("expected session reopen update");
    };
    assert!(!reopen.content_changed);
    assert_eq!(reopen.updated_ms, 1_000);
    assert_eq!(reopen.observed_ms, 5_000);

    let new_session_facts = make_facts(
        "panel-1",
        "claude",
        "sess-2",
        "/example/board",
        Some(make_why("Fix example/board", "Fix example/board", Some(lane))),
        6_000,
    );
    let StoryDecision::Update(attached) = decide_story(&[ended_alpha], &new_session_facts) else {
        panic!("expected new session attach update");
    };
    assert!(!attached.content_changed);
    assert_eq!(attached.updated_ms, 1_000);
    assert_eq!(attached.observed_ms, 6_000);
}

#[test]
fn returning_to_earlier_slug_ends_active_story_and_reopens_earlier_row() {
    let mut alpha = sample_story(
        "s-alpha",
        Some("alpha"),
        "panel-1",
        "claude",
        "sess-1",
        StoryState::Working,
        "First ask",
    );
    alpha.title = "Alpha".to_owned();
    alpha.updated_ms = 1_000;
    alpha.sessions[0].ended_ms = Some(2_000);

    let mut beta = sample_story(
        "s-beta",
        Some("beta"),
        "panel-1",
        "claude",
        "sess-1",
        StoryState::Working,
        "Second ask",
    );
    beta.title = "Beta".to_owned();
    beta.created_ms = 2_000;
    beta.updated_ms = 2_000;

    let lane_alpha = make_lane("alpha", AgentLaneState::Working, "Alpha");
    let facts = make_facts(
        "panel-1",
        "claude",
        "sess-1",
        "/example/board",
        Some(make_why("First ask", "First ask", Some(lane_alpha))),
        3_000,
    );
    let StoryDecision::Update(update) = decide_story(&[alpha, beta], &facts) else {
        panic!("expected update returning to alpha");
    };
    assert_eq!(update.story_id, "s-alpha");
    assert!(!update.content_changed);
    assert_eq!(update.updated_ms, 1_000);
    assert_eq!(update.observed_ms, 3_000);
    assert_eq!(update.end_other_stories, vec!["s-beta".to_owned()]);
}

#[test]
fn rule_5_takes_the_early_story_of_the_new_session_and_no_other() {
    let story = |id: &str, slug: Option<&str>, session: &str, words: &str| {
        sample_story(id, slug, "panel-1", "claude", session, StoryState::Working, words)
    };
    let known = [
        story("s-alpha", Some("alpha"), "sess-1", "First ask"),
        story("s-early", None, "sess-2", "Ask after the clear"),
        story("s-old", None, "sess-0", "Ask of an old session"),
    ];
    let lane = make_lane("alpha", AgentLaneState::Working, "Build alpha");
    // The lane can come in an observation that has no ask.
    for ask in ["Ask after the clear", ""] {
        let facts = make_facts(
            "panel-1",
            "claude",
            "sess-2",
            "/example/board",
            Some(make_why(ask, ask, Some(lane.clone()))),
            9_000,
        );
        let StoryDecision::Update(update) = decide_story(&known, &facts) else {
            panic!("expected an update of alpha");
        };
        assert_eq!(update.story_id, "s-alpha");
        assert_eq!(update.words, "First ask");
        assert_eq!(update.newest_words, "Ask after the clear");
        assert_eq!(update.absorb_stories, vec!["s-early".to_owned()]);
        assert!(update.end_other_stories.is_empty());
    }
}

/// A panel that a story action opened: its first session named its work with another slug.
fn story_with_action_panel() -> Story {
    let mut story = sample_story(
        "s-alpha",
        Some("alpha"),
        "panel-1",
        "claude",
        "sess-1",
        StoryState::Working,
        "First ask",
    );
    story.sessions[0].lane_slug = Some("alpha-part-two".to_owned());
    story.notes.push(StoryNoteRecord {
        panel: "panel-1".to_owned(),
        story_id: "s-alpha".to_owned(),
        agent: "claude".to_owned(),
        state: StoryNoteState::Sent,
        note_text: String::new(),
        queued_ms: 1_000,
        updated_ms: 1_000,
    });
    story
}

fn second_session(ask: &str, slug: Option<&str>) -> PanelStoryFacts {
    let lane = slug.map(|slug| make_lane(slug, AgentLaneState::Working, "New work"));
    make_facts(
        "panel-1",
        "claude",
        "sess-2",
        "/example/board",
        Some(make_why(ask, ask, lane)),
        9_000,
    )
}

#[test]
fn rule_8_takes_only_the_first_work_of_the_panel() {
    let known = [story_with_action_panel()];
    for slug in [Some("beta"), None] {
        let StoryDecision::Create(created) = decide_story(&known, &second_session("Other work", slug)) else {
            panic!("new work after a clear must give its own story, slug {slug:?}");
        };
        assert_eq!(created.words, "Other work");
        assert_eq!(created.slug.as_deref(), slug);
    }

    // Before a session of the panel names its work, the next session still joins.
    let mut open = story_with_action_panel();
    open.sessions[0].lane_slug = None;
    let StoryDecision::Update(update) = decide_story(&[open], &second_session("Other work", Some("beta"))) else {
        panic!("the first named work must join the story of the action");
    };
    assert_eq!(update.story_id, "s-alpha");
    assert_eq!(update.slug.as_deref(), Some("alpha"));
    assert_eq!(update.lane_slug.as_deref(), Some("beta"));
}

#[test]
fn rule_5_joins_the_recorded_slug_of_an_earlier_session_and_keeps_the_slug_of_the_story() {
    let facts = second_session("Go on", Some("alpha-part-two"));
    let StoryDecision::Update(update) = decide_story(&[story_with_action_panel()], &facts) else {
        panic!("the same work after a restart must stay in its story");
    };
    assert_eq!(update.story_id, "s-alpha");
    assert_eq!(update.slug.as_deref(), Some("alpha"));
    assert_eq!(update.lane_slug.as_deref(), Some("alpha-part-two"));
    assert_eq!(
        update.end_earlier_sessions,
        vec![("claude".to_owned(), "sess-1".to_owned())]
    );
}
