//! Bounds and sanitization of `PanelSummary.agent_why`: why an agent session runs and its plan. The text comes
//! from agent output and from requests that the person typed, so it is untrusted display text on each hop.

use crate::brief::sanitize_display_line;
use crate::pb::{AgentLane, AgentLaneMark, AgentLaneState, AgentLaneStep, AgentQuestion, AgentWhy};

/// The most characters of one request of the person.
pub const MAX_AGENT_WHY_ASK_CHARS: usize = 280;
/// The most UTF-8 bytes of one request of the person.
pub const MAX_AGENT_WHY_ASK_BYTES: usize = 600;
/// The most requests that `AgentWhy.ask_count` can name.
pub const MAX_AGENT_WHY_ASK_COUNT: u32 = 9;
/// The most UTF-8 bytes of a lane slug. A slug uses only ASCII letters, digits, `-`, `_` and `.`.
pub const MAX_AGENT_LANE_SLUG_BYTES: usize = 48;
/// The most characters of a lane title.
pub const MAX_AGENT_LANE_TITLE_CHARS: usize = 120;
/// The most plan steps of a lane.
pub const MAX_AGENT_LANE_STEPS: usize = 10;
/// The most characters of the text or the note of one plan step.
pub const MAX_AGENT_LANE_STEP_CHARS: usize = 120;
/// The most characters of the `next` or the `waits` text of a lane.
pub const MAX_AGENT_LANE_DETAIL_CHARS: usize = 240;
/// The most UTF-8 bytes of a plain-text question identifier (`0-9a-z`).
pub const MAX_AGENT_QUESTION_ID_BYTES: usize = 64;
/// The most UTF-8 bytes of all text of one `AgentWhy`. Notes go first, then the last steps, until it fits.
pub const MAX_AGENT_WHY_BYTES: usize = 4_096;

/// The UTF-8 byte cap of a field with `chars` characters: two bytes for each character.
const fn byte_cap(chars: usize) -> usize {
    chars * 2
}

/// Cleans an `AgentWhy` in place and returns `None` when nothing that an away device can show remains.
///
/// Each text becomes one plain line without ANSI escape sequences or control characters, cut to its cap with `…`.
/// A lane with an invalid slug or an unknown state goes away. An unknown step mark becomes no mark. A `first_ask`
/// equal to `newest_ask` becomes empty. When the text is above [`MAX_AGENT_WHY_BYTES`], the notes go first and then
/// the last steps.
#[must_use]
pub fn sanitize_agent_why(why: Option<AgentWhy>) -> Option<AgentWhy> {
    let mut why = why?;
    why.newest_ask = sanitize_display_line(&why.newest_ask, MAX_AGENT_WHY_ASK_CHARS, MAX_AGENT_WHY_ASK_BYTES);
    why.first_ask = sanitize_display_line(&why.first_ask, MAX_AGENT_WHY_ASK_CHARS, MAX_AGENT_WHY_ASK_BYTES);
    if why.newest_ask.is_empty() || why.first_ask == why.newest_ask {
        why.first_ask.clear();
    }
    why.ask_count = if why.newest_ask.is_empty() {
        0
    } else {
        why.ask_count.clamp(1, MAX_AGENT_WHY_ASK_COUNT)
    };
    why.lane = why.lane.and_then(sanitize_agent_lane);
    why.question = why.question.and_then(sanitize_agent_question);
    fit_agent_why(&mut why);
    (!why.newest_ask.is_empty() || why.lane.is_some() || why.question.is_some()).then_some(why)
}

/// Whether `id` is a valid plain-text question identifier: 1 to 64 ASCII `0-9a-z` characters.
#[must_use]
pub fn is_valid_question_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_AGENT_QUESTION_ID_BYTES
        && id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte.is_ascii_lowercase())
}

fn sanitize_agent_question(mut question: AgentQuestion) -> Option<AgentQuestion> {
    if !is_valid_question_id(&question.id) {
        return None;
    }
    question.text = sanitize_display_line(
        &question.text,
        MAX_AGENT_LANE_DETAIL_CHARS,
        byte_cap(MAX_AGENT_LANE_DETAIL_CHARS),
    );
    (!question.text.is_empty()).then_some(question)
}

fn sanitize_agent_lane(mut lane: AgentLane) -> Option<AgentLane> {
    if !is_valid_lane_slug(&lane.slug) {
        return None;
    }
    let state = AgentLaneState::try_from(lane.state).ok()?;
    if state == AgentLaneState::Unspecified {
        return None;
    }
    lane.title = sanitize_display_line(
        &lane.title,
        MAX_AGENT_LANE_TITLE_CHARS,
        byte_cap(MAX_AGENT_LANE_TITLE_CHARS),
    );
    lane.next = sanitize_display_line(
        &lane.next,
        MAX_AGENT_LANE_DETAIL_CHARS,
        byte_cap(MAX_AGENT_LANE_DETAIL_CHARS),
    );
    lane.waits = sanitize_display_line(
        &lane.waits,
        MAX_AGENT_LANE_DETAIL_CHARS,
        byte_cap(MAX_AGENT_LANE_DETAIL_CHARS),
    );
    lane.steps.truncate(MAX_AGENT_LANE_STEPS);
    for step in &mut lane.steps {
        sanitize_agent_lane_step(step);
    }
    Some(lane)
}

fn sanitize_agent_lane_step(step: &mut AgentLaneStep) {
    let cap = byte_cap(MAX_AGENT_LANE_STEP_CHARS);
    step.text = sanitize_display_line(&step.text, MAX_AGENT_LANE_STEP_CHARS, cap);
    step.note = sanitize_display_line(&step.note, MAX_AGENT_LANE_STEP_CHARS, cap);
    step.mark = AgentLaneMark::try_from(step.mark).map_or(AgentLaneMark::None as i32, |mark| mark as i32);
}

fn is_valid_lane_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.len() <= MAX_AGENT_LANE_SLUG_BYTES
        && slug
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

/// The UTF-8 bytes of all text of `why`.
#[must_use]
pub fn agent_why_text_bytes(why: &AgentWhy) -> usize {
    let lane = why.lane.as_ref().map_or(0, |lane| {
        lane.slug.len()
            + lane.title.len()
            + lane.next.len()
            + lane.waits.len()
            + lane
                .steps
                .iter()
                .map(|step| step.text.len() + step.note.len())
                .sum::<usize>()
    });
    let question = why
        .question
        .as_ref()
        .map_or(0, |question| question.id.len() + question.text.len());
    why.first_ask.len() + why.newest_ask.len() + lane + question
}

fn fit_agent_why(why: &mut AgentWhy) {
    if agent_why_text_bytes(why) <= MAX_AGENT_WHY_BYTES {
        return;
    }
    if let Some(lane) = why.lane.as_mut() {
        for step in &mut lane.steps {
            step.note.clear();
        }
    }
    while agent_why_text_bytes(why) > MAX_AGENT_WHY_BYTES {
        let Some(lane) = why.lane.as_mut() else { break };
        if lane.steps.pop().is_none() {
            break;
        }
    }
    if agent_why_text_bytes(why) > MAX_AGENT_WHY_BYTES {
        why.first_ask.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lane_with(steps: usize, text: &str) -> AgentLane {
        AgentLane {
            slug: "why-sync".into(),
            state: AgentLaneState::Working as i32,
            title: "Show the reason".into(),
            steps: (0..steps)
                .map(|idx| AgentLaneStep {
                    text: format!("{text} {idx}"),
                    mark: AgentLaneMark::Done as i32,
                    note: text.into(),
                })
                .collect(),
            next: "Run the checks".into(),
            waits: String::new(),
            stale: false,
        }
    }

    #[test]
    fn a_clean_why_with_a_lane_stays_and_a_repeated_first_ask_goes() {
        let why = AgentWhy {
            first_ask: "Fix the build".into(),
            newest_ask: "  Fix \x1b[31mthe\x1b[0m\tbuild\n".into(),
            ask_count: 40,
            lane: Some(lane_with(2, "step")),
            question: None,
        };
        let clean = sanitize_agent_why(Some(why)).expect("why stays");
        assert_eq!(clean.newest_ask, "Fix the build");
        assert_eq!(clean.first_ask, "");
        assert_eq!(clean.ask_count, MAX_AGENT_WHY_ASK_COUNT);
        let lane = clean.lane.expect("lane stays");
        assert_eq!(lane.steps.len(), 2);
        assert_eq!(lane.next, "Run the checks");
    }

    #[test]
    fn a_bad_slug_or_an_unknown_state_removes_the_lane_and_an_empty_why_goes() {
        let mut bad_slug = lane_with(1, "step");
        bad_slug.slug = "has space".into();
        assert_eq!(
            sanitize_agent_why(Some(AgentWhy {
                lane: Some(bad_slug),
                ..AgentWhy::default()
            })),
            None
        );
        let mut bad_state = lane_with(1, "step");
        bad_state.state = 99;
        let why = sanitize_agent_why(Some(AgentWhy {
            newest_ask: "Ship it".into(),
            ask_count: 0,
            lane: Some(bad_state),
            ..AgentWhy::default()
        }))
        .expect("the ask stays");
        assert!(why.lane.is_none());
        assert_eq!(why.ask_count, 1);
        assert_eq!(sanitize_agent_why(Some(AgentWhy::default())), None);
    }

    #[test]
    fn unknown_marks_become_none_and_long_text_is_cut() {
        let mut lane = lane_with(MAX_AGENT_LANE_STEPS + 3, "step");
        lane.steps[0].mark = 77;
        lane.title = "t".repeat(500);
        let why = sanitize_agent_why(Some(AgentWhy {
            newest_ask: "ø".repeat(1_000),
            lane: Some(lane),
            ..AgentWhy::default()
        }))
        .expect("why stays");
        assert!(why.newest_ask.chars().count() <= MAX_AGENT_WHY_ASK_CHARS);
        assert!(why.newest_ask.len() <= MAX_AGENT_WHY_ASK_BYTES);
        let lane = why.lane.expect("lane stays");
        assert_eq!(lane.steps.len(), MAX_AGENT_LANE_STEPS);
        assert_eq!(lane.steps[0].mark, AgentLaneMark::None as i32);
        assert!(lane.title.chars().count() <= MAX_AGENT_LANE_TITLE_CHARS);
    }

    #[test]
    fn text_above_the_budget_drops_notes_then_the_last_steps() {
        let wide = "é".repeat(MAX_AGENT_LANE_STEP_CHARS);
        let mut lane = lane_with(MAX_AGENT_LANE_STEPS, &wide);
        lane.title = "é".repeat(1_000);
        lane.next = "é".repeat(1_000);
        lane.waits = "é".repeat(1_000);
        let why = sanitize_agent_why(Some(AgentWhy {
            first_ask: "ø".repeat(400),
            newest_ask: "å".repeat(400),
            ask_count: 3,
            lane: Some(lane),
            question: Some(AgentQuestion {
                id: "0123456789abcdef".into(),
                text: "Should I merge #218?".into(),
            }),
        }))
        .expect("why stays");
        assert!(agent_why_text_bytes(&why) <= MAX_AGENT_WHY_BYTES);
        assert_eq!(
            why.question.as_ref().map(|q| (q.id.as_str(), q.text.as_str())),
            Some(("0123456789abcdef", "Should I merge #218?"))
        );
        let lane = why.lane.expect("lane stays");
        assert!(lane.steps.iter().all(|step| step.note.is_empty()));
        assert!(lane.steps.len() < MAX_AGENT_LANE_STEPS);
        assert_ne!(lane.steps.len(), 0, "a step stays");
    }

    #[test]
    fn bad_question_id_or_empty_text_removes_only_the_question_and_keeps_limits() {
        for bad in [
            AgentQuestion {
                id: String::new(),
                text: "Should I merge?".into(),
            },
            AgentQuestion {
                id: "UPPER0123456789a".into(),
                text: "Should I merge?".into(),
            },
            AgentQuestion {
                id: "bad-dash".into(),
                text: "Should I merge?".into(),
            },
            AgentQuestion {
                id: "a".repeat(MAX_AGENT_QUESTION_ID_BYTES + 1),
                text: "Should I merge?".into(),
            },
            AgentQuestion {
                id: "0123456789abcdef".into(),
                text: " \x1b[31m\t\n ".into(),
            },
        ] {
            let clean = sanitize_agent_why(Some(AgentWhy {
                newest_ask: "Ship it".into(),
                question: Some(bad),
                ..AgentWhy::default()
            }))
            .expect("the ask stays");
            assert_eq!(clean.newest_ask, "Ship it");
            assert_eq!(clean.question, None);
        }

        let long_question = AgentQuestion {
            id: "a".repeat(MAX_AGENT_QUESTION_ID_BYTES),
            text: "ø".repeat(500),
        };
        let clean = sanitize_agent_why(Some(AgentWhy {
            question: Some(long_question),
            ..AgentWhy::default()
        }))
        .expect("question alone keeps why");
        let q = clean.question.expect("valid question stays");
        assert_eq!(q.id.len(), MAX_AGENT_QUESTION_ID_BYTES);
        assert!(q.text.chars().count() <= MAX_AGENT_LANE_DETAIL_CHARS);
        assert!(q.text.len() <= byte_cap(MAX_AGENT_LANE_DETAIL_CHARS));
    }
}
