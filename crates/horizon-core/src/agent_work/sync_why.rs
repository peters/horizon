//! Converts the derived why summary of an agent conversation to the `PanelSummary.agent_why` wire message and back.

use horizon_conversation::{BlockId, LaneMark, LaneState, LaneStep, LaneSummary, WhyAsk, WhySummary};
use horizon_sync_protocol::sanitize_agent_why;
pub use horizon_sync_protocol::{AgentLane, AgentLaneMark, AgentLaneState, AgentLaneStep, AgentWhy};

/// Returns the wire form of `summary`, sanitized and bounded, or `None` when it has no request and no lane.
///
/// The newest request is the newest message of the person that is not a short answer to a question, or the newest
/// message when all are short answers. The first request is the oldest message that the summary keeps.
#[must_use]
pub fn agent_why_from_summary(summary: &WhySummary) -> Option<AgentWhy> {
    let newest = summary
        .asks
        .iter()
        .find(|ask| ask.answers.is_none())
        .or_else(|| summary.asks.first());
    let first = summary.asks.last();
    let why = AgentWhy {
        first_ask: first.map(|ask| ask.text.clone()).unwrap_or_default(),
        newest_ask: newest.map(|ask| ask.text.clone()).unwrap_or_default(),
        ask_count: u32::try_from(summary.asks.len()).unwrap_or(u32::MAX),
        lane: summary.lane.as_ref().map(agent_lane_from_summary),
    };
    sanitize_agent_why(Some(why))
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
                block: BlockId(9),
                fresh: true,
            }),
        };
        let why = agent_why_from_summary(&summary).expect("why");
        assert_eq!(why.newest_ask, "Also show the plan");
        assert_eq!(why.first_ask, "Add the reason to the board");
        assert_eq!(why.ask_count, 3);
        let lane = why.lane.expect("lane");
        assert_eq!(lane.state, AgentLaneState::NeedsYou as i32);
        assert!(!lane.stale);
        assert_eq!(lane.steps[1].mark, AgentLaneMark::Waits as i32);
        assert_eq!(lane.steps[1].note, "your yes");
        assert_eq!(lane.waits, "your yes");

        // The way back keeps the two requests and the whole lane, and no line to jump to.
        let mut back = summary_from_agent_why(&agent_why_from_summary(&summary).expect("why")).expect("summary");
        let texts: Vec<_> = back.asks.iter().map(|ask| ask.text.as_str()).collect();
        assert_eq!(texts, ["Also show the plan", "Add the reason to the board"]);
        assert!(back.asks.iter().all(|ask| ask.block == NO_BLOCK));
        let lane = back.lane.as_mut().expect("lane");
        assert_eq!(lane.block, NO_BLOCK);
        lane.block = BlockId(9);
        assert_eq!(back.lane, summary.lane);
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
