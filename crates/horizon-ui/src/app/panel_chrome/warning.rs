//! The warning of an agent panel about how the agent uses its context. The panel head shows one short warning, and
//! the Details drawer explains it. A warning needs a measured fact: an agent that gives no numbers gets no warning.

use egui::Color32;
use horizon_core::agent_work::{CompactionPace, InstructionUse, PanelGitFacts};

use super::context::format_context_tokens;
use super::details::DetailsPair;
use crate::theme;

const RULES_CUT: &str = "rules cut";
const COMPACTS_OFTEN: &str = "compacts often";

/// The warning word of the panel head, or `None` when nothing is wrong. Only one warning has room there. An agent
/// that did not read its rules can do wrong work, so that warning comes first; Details explains each of them.
#[must_use]
pub(in crate::app) fn agent_warning(facts: &PanelGitFacts) -> Option<&'static str> {
    if facts.instructions.as_ref().is_some_and(InstructionUse::is_cut) {
        return Some(RULES_CUT);
    }
    facts
        .compaction_pace
        .is_some_and(|pace| pace.is_often())
        .then_some(COMPACTS_OFTEN)
}

const BYTES_PER_KB: u64 = 1024;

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
    let mut details = facts.compaction_pace.map(compaction_details).unwrap_or_default();
    details.extend(facts.instructions.as_ref().map(instruction_details).unwrap_or_default());
    // The sort keeps the order of equal items, so the notes stand after all pairs.
    details.sort_by_key(|pair| pair.note);
    details
}

fn instruction_details(instructions: &InstructionUse) -> Vec<DetailsPair> {
    let cut = instructions.is_cut();
    let read = instructions.read_bytes.div_ceil(BYTES_PER_KB);
    let total = instructions.total_bytes.div_ceil(BYTES_PER_KB);
    let value = if cut {
        format!("reads {read} of {total} KB")
    } else {
        format!("reads all {total} KB")
    };
    let mut details = vec![DetailsPair {
        warns: cut,
        tooltip: Some("How much of the AGENTS.md files the agent read when this session started.".to_owned()),
        ..DetailsPair::plain("Instructions", value)
    }];
    if cut {
        let unread = instructions.total_bytes.saturating_sub(instructions.read_bytes);
        details.push(DetailsPair {
            warns: true,
            note: true,
            ..DetailsPair::plain("Codex did not read all of AGENTS.md", unread_text(unread, instructions))
        });
    }
    details
}

fn unread_text(unread_bytes: u64, instructions: &InstructionUse) -> String {
    let more = match instructions.more_unread_sections {
        0 => String::new(),
        1 => ", and 1 more section".to_owned(),
        more => format!(", and {more} more sections"),
    };
    let mut text = format!("It dropped the last {} KB.", unread_bytes.div_ceil(BYTES_PER_KB));
    if !instructions.unread_sections.is_empty() {
        text = format!("{text} Not read: {}{more}.", instructions.unread_sections.join(", "));
    }
    text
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
    fn cut_rules_win_the_head_and_details_name_the_unread_sections_after_all_pairs() {
        let mut facts = facts(10);
        facts.instructions = Some(InstructionUse {
            read_bytes: 32 * 1024,
            total_bytes: 97 * 1024,
            unread_sections: vec!["Releases".into(), "Worktrees".into()],
            more_unread_sections: 4,
        });
        assert_eq!(agent_warning(&facts), Some("rules cut"));
        let details = agent_context_details(&facts);
        let labels: Vec<_> = details.iter().map(|pair| (pair.label, pair.note, pair.warns)).collect();
        assert_eq!(
            labels,
            [
                ("Compacts", false, true),
                ("Instructions", false, true),
                ("This session compacts often", true, true),
                ("Codex did not read all of AGENTS.md", true, true),
            ]
        );
        assert_eq!(details[1].value, "reads 32 of 97 KB");
        assert_eq!(
            details[3].value,
            "It dropped the last 65 KB. Not read: Releases, Worktrees, and 4 more sections."
        );
    }

    #[test]
    fn instructions_that_were_read_give_a_size_without_a_warning() {
        let facts = PanelGitFacts {
            instructions: Some(InstructionUse {
                read_bytes: 24_000,
                total_bytes: 24_000,
                unread_sections: Vec::new(),
                more_unread_sections: 0,
            }),
            ..PanelGitFacts::default()
        };
        assert_eq!(agent_warning(&facts), None);
        let details = agent_context_details(&facts);
        assert_eq!(details.len(), 1);
        assert_eq!(
            (details[0].value.as_str(), details[0].warns),
            ("reads all 24 KB", false)
        );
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
