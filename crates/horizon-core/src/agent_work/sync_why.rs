//! Converts the derived why summary of an agent conversation to the `PanelSummary.agent_why` wire message and back.

use std::fmt::Write as _;

use horizon_conversation::{BlockId, LaneMark, LaneState, LaneStep, LaneSummary, WhyAsk, WhySummary};
use horizon_sync_protocol::sanitize_agent_why;
pub use horizon_sync_protocol::{AgentLane, AgentLaneMark, AgentLaneState, AgentLaneStep, AgentQuestion, AgentWhy};
use sha2::{Digest, Sha256};

use crate::Attention;

/// Stable 16-character lowercase hex identifier for a plain-text agent question:
/// SHA-256 over the lane slug, one zero byte, and the question text without any white space.
#[must_use]
pub fn plain_question_id(slug: &str, question: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(slug.as_bytes());
    hasher.update([0u8]);
    for word in question.split_whitespace() {
        hasher.update(word.as_bytes());
    }
    let digest = hasher.finalize();
    let mut id = String::with_capacity(16);
    for byte in &digest[..8] {
        let _ = write!(&mut id, "{byte:02x}");
    }
    id
}

const PLAIN_QUESTION_PROMPT_PREFIX: &str = "question:";

/// Whether `question:<question_id>:<panel_id>` passes [`horizon_sync_protocol::validate_sync_id`] without allocating.
#[must_use]
pub fn plain_question_prompt_id_is_valid(question_id: &str, panel_id: &str) -> bool {
    horizon_sync_protocol::validate_sync_id(question_id, "question_id").is_ok()
        && horizon_sync_protocol::validate_sync_id(panel_id, "panel_id").is_ok()
        && PLAIN_QUESTION_PROMPT_PREFIX.len() + question_id.len() + 1 + panel_id.len()
            <= horizon_sync_protocol::MAX_ID_BYTES
}

/// Stable push-alert prompt ID `question:<question_id>:<panel_id>`, or `None` when `validate_sync_id` refuses it.
#[must_use]
pub fn plain_question_prompt_id(question_id: &str, panel_id: &str) -> Option<String> {
    if !plain_question_prompt_id_is_valid(question_id, panel_id) {
        return None;
    }
    let prompt_id = format!("{PLAIN_QUESTION_PROMPT_PREFIX}{question_id}:{panel_id}");
    horizon_sync_protocol::validate_sync_id(&prompt_id, "prompt_id")
        .ok()
        .map(|()| prompt_id)
}

/// Whether a home panel may publish or alert on a plain-text question right now:
/// the program runs, the turn of the agent ended, and no prompt is active in the summary.
///
/// An agent often asks while its own tasks still run in the background, and it takes a message in that state too.
#[must_use]
pub const fn plain_question_is_live(attention: Attention, has_active_prompt: bool, running: bool) -> bool {
    running && !has_active_prompt && matches!(attention, Attention::Idle | Attention::Done | Attention::Background)
}

/// Returns the wire form of `summary`, sanitized and bounded, or `None` when it has no request and no lane.
///
/// The newest request is the newest message of the person that is not a short answer to a question, or the newest
/// message when all are short answers. The first request is the oldest message that the summary keeps.
#[must_use]
pub fn agent_why_from_summary(summary: &WhySummary) -> Option<AgentWhy> {
    agent_why_from_sources(Some(summary), None)
}

/// [`agent_why_from_summary`] with the newest lane `logged` of the session log.
///
/// The terminal loses the rows of a plan in a long session, and some agents have no reader for their rows. The log
/// keeps each message. So its lane counts when the summary has none, or has the same one without title or steps.
#[must_use]
pub fn agent_why_from_sources(summary: Option<&WhySummary>, logged: Option<&LaneSummary>) -> Option<AgentWhy> {
    let none = WhySummary::default();
    let summary = summary.unwrap_or(&none);
    let shown = summary.lane.as_ref();
    let lane = shown
        .filter(|shown| logged.is_none_or(|logged| !completes(logged, shown)))
        .or(logged);
    let newest = summary
        .asks
        .iter()
        .find(|ask| ask.answers.is_none())
        .or_else(|| summary.asks.first());
    let first = summary.asks.last();
    let question = summary.lane.as_ref().and_then(|lane| {
        let text = lane.question.as_deref()?;
        Some(AgentQuestion {
            id: plain_question_id(&lane.slug, text),
            text: text.to_owned(),
        })
    });
    let why = AgentWhy {
        first_ask: first.map(|ask| ask.text.clone()).unwrap_or_default(),
        newest_ask: newest.map(|ask| ask.text.clone()).unwrap_or_default(),
        ask_count: u32::try_from(summary.asks.len()).unwrap_or(u32::MAX),
        lane: lane.map(agent_lane_from_summary),
        question,
    };
    sanitize_agent_why(Some(why))
}

fn completes(logged: &LaneSummary, shown: &LaneSummary) -> bool {
    logged.slug == shown.slug
        && ((shown.steps.is_empty() && !logged.steps.is_empty()) || (shown.title.is_none() && logged.title.is_some()))
}

/// Block of a request that has no line in a document, so that nothing can jump to it.
const NO_BLOCK: BlockId = BlockId(u64::MAX);

/// Returns the summary that `why` describes, or `None` when it names no request.
///
/// The wire has at most two requests, and no line of either. An open question is not on the wire.
#[must_use]
pub fn summary_from_agent_why(why: &AgentWhy) -> Option<WhySummary> {
    let asks: Vec<_> = [&why.newest_ask, &why.first_ask]
        .into_iter()
        .filter(|text| !text.is_empty())
        .map(|text| WhyAsk {
            block: NO_BLOCK,
            text: text.clone(),
            answers: None,
        })
        .collect();
    (!asks.is_empty()).then(|| WhySummary {
        asks,
        asked: None,
        lane: why.lane.as_ref().and_then(summary_from_agent_lane),
    })
}

fn summary_from_agent_lane(lane: &AgentLane) -> Option<LaneSummary> {
    let present = |text: &String| (!text.is_empty()).then(|| text.clone());
    Some(LaneSummary {
        slug: lane.slug.clone(),
        state: match lane.state() {
            AgentLaneState::Unspecified => return None,
            AgentLaneState::Working => LaneState::Working,
            AgentLaneState::NeedsYou => LaneState::NeedsYou,
            AgentLaneState::Waits => LaneState::Waits,
            AgentLaneState::Parked => LaneState::Parked,
            AgentLaneState::Done => LaneState::Done,
        },
        title: present(&lane.title),
        steps: lane
            .steps
            .iter()
            .map(|step| LaneStep {
                text: step.text.clone(),
                mark: match step.mark() {
                    AgentLaneMark::None => None,
                    AgentLaneMark::Done => Some(LaneMark::Done),
                    AgentLaneMark::Working => Some(LaneMark::Working),
                    AgentLaneMark::Waits => Some(LaneMark::Waits),
                },
                note: present(&step.note),
            })
            .collect(),
        next: present(&lane.next),
        waits: present(&lane.waits),
        question: None,
        block: NO_BLOCK,
        fresh: !lane.stale,
    })
}

fn agent_lane_from_summary(lane: &LaneSummary) -> AgentLane {
    AgentLane {
        slug: lane.slug.clone(),
        state: wire_lane_state(lane.state) as i32,
        title: lane.title.clone().unwrap_or_default(),
        steps: lane
            .steps
            .iter()
            .map(|step| AgentLaneStep {
                text: step.text.clone(),
                mark: step.mark.map_or(AgentLaneMark::None, wire_lane_mark) as i32,
                note: step.note.clone().unwrap_or_default(),
            })
            .collect(),
        next: lane.next.clone().unwrap_or_default(),
        waits: lane.waits.clone().unwrap_or_default(),
        stale: !lane.fresh,
    }
}

const fn wire_lane_state(state: LaneState) -> AgentLaneState {
    match state {
        LaneState::Working => AgentLaneState::Working,
        LaneState::NeedsYou => AgentLaneState::NeedsYou,
        LaneState::Waits => AgentLaneState::Waits,
        LaneState::Parked => AgentLaneState::Parked,
        LaneState::Done => AgentLaneState::Done,
    }
}

const fn wire_lane_mark(mark: LaneMark) -> AgentLaneMark {
    match mark {
        LaneMark::Done => AgentLaneMark::Done,
        LaneMark::Working => AgentLaneMark::Working,
        LaneMark::Waits => AgentLaneMark::Waits,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(text: &str, answers: Option<&str>) -> WhyAsk {
        WhyAsk {
            block: BlockId(1),
            text: text.into(),
            answers: answers.map(Into::into),
        }
    }

    #[test]
    fn asks_and_a_fresh_lane_become_the_wire_message() {
        let summary = WhySummary {
            asks: vec![
                ask("yes", Some("Run the checks?")),
                ask("Also show the plan", None),
                ask("Add the reason to the board", None),
            ],
            asked: None,
            lane: Some(LaneSummary {
                slug: "why-sync".into(),
                state: LaneState::NeedsYou,
                title: Some("Agent why".into()),
                steps: vec![
                    LaneStep {
                        text: "Wire field".into(),
                        mark: Some(LaneMark::Done),
                        note: None,
                    },
                    LaneStep {
                        text: "Merge".into(),
                        mark: Some(LaneMark::Waits),
                        note: Some("your yes".into()),
                    },
                ],
                next: None,
                waits: Some("your yes".into()),
                question: Some("Should I merge?".into()),
                block: BlockId(9),
                fresh: true,
            }),
        };
        let why = agent_why_from_summary(&summary).expect("why");
        assert_eq!(why.newest_ask, "Also show the plan");
        assert_eq!(why.first_ask, "Add the reason to the board");
        assert_eq!(why.ask_count, 3);
        let question = why.question.as_ref().expect("question");
        assert_eq!(question.text, "Should I merge?");
        assert_eq!(question.id, plain_question_id("why-sync", "Should I merge?"));
        let lane = why.lane.expect("lane");
        assert_eq!(lane.state, AgentLaneState::NeedsYou as i32);
        assert!(!lane.stale);
        assert_eq!(lane.steps[1].mark, AgentLaneMark::Waits as i32);
        assert_eq!(lane.steps[1].note, "your yes");
        assert_eq!(lane.waits, "your yes");

        // The way back keeps the two requests and the whole lane, ignores question, and has no line to jump to.
        let mut back = summary_from_agent_why(&agent_why_from_summary(&summary).expect("why")).expect("summary");
        let texts: Vec<_> = back.asks.iter().map(|ask| ask.text.as_str()).collect();
        assert_eq!(texts, ["Also show the plan", "Add the reason to the board"]);
        assert!(back.asks.iter().all(|ask| ask.block == NO_BLOCK));
        let lane = back.lane.as_mut().expect("lane");
        assert_eq!(lane.block, NO_BLOCK);
        assert_eq!(lane.question, None);
        lane.block = BlockId(9);
        lane.question = Some("Should I merge?".into());
        assert_eq!(back.lane, summary.lane);
    }

    #[test]
    fn the_lane_of_the_session_log_fills_what_the_terminal_lost() {
        let lane = |slug: &str, title: Option<&str>, steps: &[&str]| LaneSummary {
            slug: slug.into(),
            state: LaneState::Working,
            title: title.map(Into::into),
            steps: steps
                .iter()
                .map(|text| LaneStep {
                    text: (*text).into(),
                    mark: None,
                    note: None,
                })
                .collect(),
            next: None,
            waits: None,
            question: None,
            block: BlockId(1),
            fresh: true,
        };
        let summary = |lane| WhySummary {
            asks: vec![ask("Fix the build", None)],
            asked: None,
            lane,
        };
        let published = |shown: Option<LaneSummary>, logged: Option<&LaneSummary>| {
            let lane = agent_why_from_sources(Some(&summary(shown)), logged)?.lane?;
            Some((lane.slug, lane.title, lane.steps.len()))
        };
        let logged = lane("tide", Some("Tide report"), &["read", "write"]);
        let whole = Some(("tide".to_owned(), "Tide report".to_owned(), 2));
        assert_eq!(published(None, Some(&logged)), whole);
        assert_eq!(published(Some(lane("tide", None, &[])), Some(&logged)), whole);

        // The terminal has the newer lane until the next scan of the log.
        let newer = lane("harbor", Some("Harbor fix"), &["look"]);
        let shown = Some(("harbor".to_owned(), "Harbor fix".to_owned(), 1));
        assert_eq!(published(Some(newer.clone()), Some(&logged)), shown);
        assert_eq!(published(Some(newer), None), shown);

        // An agent without a reader for its rows has only the log.
        let why = agent_why_from_sources(None, Some(&logged)).expect("why");
        assert!(why.newest_ask.is_empty() && why.question.is_none());
        assert_eq!(why.lane.map(|lane| lane.title), Some("Tide report".to_owned()));
        assert_eq!(agent_why_from_sources(None, None), None);
    }

    #[test]
    fn plain_question_id_ignores_whitespace_and_changes_with_word_or_slug() {
        let a = plain_question_id("harbor", "Should I merge #218?");
        let b = plain_question_id("harbor", "Should I\n  merge\t#218?");
        let c = plain_question_id("harbor", "Should I merge #219?");
        let d = plain_question_id("tide", "Should I merge #218?");
        assert_eq!(a.len(), 16);
        assert!(
            a.bytes()
                .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
        );
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_ne!(a, d);

        assert_eq!(
            plain_question_prompt_id(&a, "panel-1").as_deref(),
            Some(format!("question:{a}:panel-1").as_str())
        );
        assert!(plain_question_prompt_id_is_valid(&a, "panel-1"));
        assert!(plain_question_prompt_id("", "panel-1").is_none() && plain_question_prompt_id(&a, "").is_none());
        assert_eq!(plain_question_prompt_id(&a, "bad space"), None);
        let oversized = "p".repeat(horizon_sync_protocol::MAX_ID_BYTES);
        assert!(
            plain_question_prompt_id(&a, &oversized).is_none() && !plain_question_prompt_id_is_valid(&a, &oversized)
        );
    }

    #[test]
    fn a_wire_message_without_a_request_or_a_lane_state_gives_no_summary_or_no_lane() {
        let lane = AgentLane {
            slug: "why-sync".into(),
            stale: true,
            ..AgentLane::default()
        };
        let mut why = AgentWhy {
            lane: Some(lane),
            ..AgentWhy::default()
        };
        assert_eq!(summary_from_agent_why(&why), None);
        why.newest_ask = "Fix the build".into();
        let summary = summary_from_agent_why(&why).expect("summary");
        assert_eq!((summary.asks.len(), summary.lane), (1, None));
        why.lane.as_mut().expect("lane").state = AgentLaneState::Waits as i32;
        let lane = summary_from_agent_why(&why)
            .and_then(|summary| summary.lane)
            .expect("lane");
        assert!(!lane.fresh && lane.waits.is_none() && lane.title.is_none());
    }

    #[test]
    fn an_empty_summary_has_no_wire_message_and_a_single_ask_has_no_first_ask() {
        assert_eq!(agent_why_from_summary(&WhySummary::default()), None);
        let summary = WhySummary {
            asks: vec![ask("Fix the build", None)],
            ..WhySummary::default()
        };
        let why = agent_why_from_summary(&summary).expect("why");
        assert_eq!(why.newest_ask, "Fix the build");
        assert_eq!(why.first_ask, "");
        assert!(why.lane.is_none());
    }
}
