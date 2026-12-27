//! The warning of an agent panel about how the agent uses its context. The panel head shows one short warning, and
//! the Details drawer explains it. A warning needs a measured fact: an agent that gives no numbers gets no warning.

use egui::Color32;
use horizon_core::agent_work::{CompactionPace, PanelGitFacts};

use super::context::format_context_tokens;
use super::details::DetailsPair;
use crate::theme;

const COMPACTS_OFTEN: &str = "compacts often";

/// The warning word of the panel head, or `None` when nothing is wrong.
#[must_use]
pub(in crate::app) fn agent_warning(facts: &PanelGitFacts) -> Option<&'static str> {
    facts
        .compaction_pace
        .is_some_and(|pace| pace.is_often())
        .then_some(COMPACTS_OFTEN)
}

/// The least contrast of small text (WCAG AA).
const MIN_CONTRAST: f32 = 4.5;

/// The caution yellow, moved toward the text color only as far as `fill` needs to keep small text readable.
#[must_use]
pub(super) fn warning_color(fill: Color32) -> Color32 {
    let yellow = theme::PALETTE_YELLOW();
    [0.0, 0.15, 0.3, 0.45, 0.6]
        .into_iter()
        .map(|amount| theme::blend(yellow, theme::FG(), amount))
        .find(|color| theme::contrast_ratio(*color, fill) >= MIN_CONTRAST)
        .unwrap_or_else(theme::FG)
}

/// The Details pairs and notes about the context of an agent, in the order of the drawer.
#[must_use]
pub(in crate::app) fn agent_context_details(facts: &PanelGitFacts) -> Vec<DetailsPair> {
    facts.compaction_pace.map(compaction_details).unwrap_or_default()
}

fn compaction_details(pace: CompactionPace) -> Vec<DetailsPair> {
    let often = pace.is_often();
    let value = match pace.requests {
        1 => "every request".to_owned(),
        requests => format!("every {requests} requests"),
    };
    let mut details = vec![DetailsPair {
        warns: often,
        tooltip: Some(
            "The median count of requests between the newest automatic compactions of this session.".to_owned(),
        ),
        ..DetailsPair::plain("Compacts", value)
    }];
    if often {
        details.push(DetailsPair {
            warns: true,
            note: true,
            ..DetailsPair::plain(
                "This session compacts often",
                format!(
                    "It starts at {} tokens after a compaction and compacts again at {}.",
                    format_context_tokens(pace.start_tokens),
                    format_context_tokens(pace.end_tokens)
                ),
            )
        });
    }
    details
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_egui::with_theme;

    fn facts(requests: u32) -> PanelGitFacts {
        PanelGitFacts {
            compaction_pace: Some(CompactionPace {
                requests,
                start_tokens: 128_000,
                end_tokens: 167_200,
            }),
            ..PanelGitFacts::default()
        }
    }

    #[test]
    fn a_session_that_compacts_often_warns_and_explains_it() {
        let facts = facts(10);
        assert_eq!(agent_warning(&facts), Some("compacts often"));
        let details = agent_context_details(&facts);
        assert_eq!(details.len(), 2);
        assert_eq!(
            (details[0].label, details[0].value.as_str()),
            ("Compacts", "every 10 requests")
        );
        assert!(details[0].warns && !details[0].note);
        assert!(details[1].warns && details[1].note);
        assert_eq!(
            details[1].value,
            "It starts at 128k tokens after a compaction and compacts again at 167k."
        );
    }

    #[test]
    fn a_healthy_session_shows_its_pace_without_a_warning_and_an_unknown_one_shows_nothing() {
        let healthy = facts(270);
        assert_eq!(agent_warning(&healthy), None);
        let details = agent_context_details(&healthy);
        assert_eq!(details.len(), 1);
        assert_eq!(details[0].value, "every 270 requests");
        assert!(!details[0].warns);
        assert_eq!(agent_context_details(&facts(1))[0].value, "every request");

        let unknown = PanelGitFacts::default();
        assert_eq!(agent_warning(&unknown), None);
        assert!(agent_context_details(&unknown).is_empty());
    }

    #[test]
    fn the_warning_is_readable_on_the_head_and_on_the_drawer_in_both_themes() {
        for resolved in [theme::ResolvedTheme::Dark, theme::ResolvedTheme::Light] {
            let _guard = with_theme(resolved);
            for fill in [theme::PANEL_BG_ALT(), super::super::details::drawer_fill()] {
                assert!(
                    theme::contrast_ratio(warning_color(fill), fill) >= MIN_CONTRAST,
                    "{resolved:?}"
                );
            }
        }
    }
}
