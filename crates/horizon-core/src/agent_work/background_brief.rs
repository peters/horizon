//! Synthesizes the published `brief_now` text for an agent panel that waits
//! for background work after its turn ended.

use crate::Attention;
use crate::agent_work::AgentBrief;

/// Returns the `AgentBrief` to publish in a Device Sync `PanelSummary`.
///
/// When `attention` is [`Attention::Background`], `background_tasks` is at
/// least `1`, and `brief` has an empty `now` (or is `None`), `now` becomes
/// `"1 background job"` or `"<N> background jobs"`. Any existing `now` text,
/// any other attention state, and a zero count leave `brief` unchanged.
#[must_use]
pub fn published_agent_brief(
    brief: Option<&AgentBrief>,
    attention: Attention,
    background_tasks: u32,
) -> Option<AgentBrief> {
    if attention != Attention::Background
        || background_tasks == 0
        || brief.is_some_and(|existing| !existing.now.is_empty())
    {
        return brief.cloned();
    }
    let mut out = brief.cloned().unwrap_or_default();
    out.now = if background_tasks == 1 {
        "1 background job".to_owned()
    } else {
        format!("{background_tasks} background jobs")
    };
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_now_brief() -> AgentBrief {
        AgentBrief {
            goal: "Check tide offsets".into(),
            now: String::new(),
            result: "Started checks".into(),
        }
    }

    #[test]
    fn background_with_zero_one_and_three_jobs() {
        let base = empty_now_brief();
        assert_eq!(published_agent_brief(None, Attention::Background, 0), None);
        assert_eq!(
            published_agent_brief(Some(&base), Attention::Background, 0),
            Some(base.clone())
        );

        assert_eq!(
            published_agent_brief(None, Attention::Background, 1),
            Some(AgentBrief {
                goal: String::new(),
                now: "1 background job".into(),
                result: String::new(),
            })
        );
        assert_eq!(
            published_agent_brief(Some(&base), Attention::Background, 1),
            Some(AgentBrief {
                goal: "Check tide offsets".into(),
                now: "1 background job".into(),
                result: "Started checks".into(),
            })
        );
        assert_eq!(
            published_agent_brief(Some(&base), Attention::Background, 3),
            Some(AgentBrief {
                goal: "Check tide offsets".into(),
                now: "3 background jobs".into(),
                result: "Started checks".into(),
            })
        );
    }

    #[test]
    fn non_background_attention_leaves_brief_unchanged() {
        let base = empty_now_brief();
        for attention in [
            Attention::Idle,
            Attention::Working,
            Attention::Done,
            Attention::NeedsYou,
        ] {
            assert_eq!(published_agent_brief(None, attention, 3), None);
            assert_eq!(published_agent_brief(Some(&base), attention, 3), Some(base.clone()));
        }
    }

    #[test]
    fn existing_brief_now_stays_unchanged() {
        let with_now = AgentBrief {
            goal: "Check tide offsets".into(),
            now: "Bash cargo test".into(),
            result: String::new(),
        };
        assert_eq!(
            published_agent_brief(Some(&with_now), Attention::Background, 3),
            Some(with_now)
        );
    }
}
