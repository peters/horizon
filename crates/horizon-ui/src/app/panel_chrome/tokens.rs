//! Details drawer readout for the cumulative tokens used by an agent session.

use horizon_core::PanelKind;
use horizon_core::agent_work::PanelGitFacts;

use super::context::format_context_tokens;
use super::details::DetailsPair;

/// Explanation tooltip on the `Tokens` pair of the Details drawer.
pub(in crate::app) const TOKENS_DETAILS_TOOLTIP: &str =
    "Tokens used by this session. New counts input, cache write, and output tokens.";

/// Formats the `Tokens` value for a local agent panel, or `None` for non-agent panels.
#[must_use]
pub(in crate::app) fn format_session_tokens(
    kind: PanelKind,
    facts: Option<&PanelGitFacts>,
    helper_tokens_text: Option<&str>,
) -> Option<String> {
    if !kind.is_agent() {
        return None;
    }
    if !matches!(kind, PanelKind::Claude | PanelKind::Codex) {
        return Some("not known".to_owned());
    }
    let Some(facts) = facts else {
        return Some("not known".to_owned());
    };
    if !facts.tokens_complete {
        return Some(if facts.tokens.is_some() {
            "counting".to_owned()
        } else {
            "not known".to_owned()
        });
    }
    let Some(totals) = facts.tokens else {
        return Some("not known".to_owned());
    };
    let total = format_context_tokens(totals.total());
    let new = format_context_tokens(totals.new_tokens());
    if let Some(helpers) = helper_tokens_text {
        Some(format!("{total} ({new} new) and helpers {helpers}"))
    } else {
        Some(format!("{total} ({new} new)"))
    }
}

/// Builds the `Tokens` Details drawer pair for a local panel.
#[must_use]
pub(in crate::app) fn session_tokens_details_pair(
    kind: PanelKind,
    facts: Option<&PanelGitFacts>,
    helper_tokens_text: Option<&str>,
) -> Option<DetailsPair> {
    let value = format_session_tokens(kind, facts, helper_tokens_text)?;
    Some(DetailsPair {
        tooltip: Some(TOKENS_DETAILS_TOOLTIP.to_owned()),
        ..DetailsPair::plain("Tokens", value)
    })
}

#[cfg(test)]
mod tests {
    use horizon_core::PanelKind;
    use horizon_core::agent_work::{PanelGitFacts, TokenTotals};

    use super::*;

    fn facts_with(tokens: Option<TokenTotals>, tokens_complete: bool) -> PanelGitFacts {
        PanelGitFacts {
            tokens,
            tokens_complete,
            ..PanelGitFacts::default()
        }
    }

    #[test]
    fn desktop_tokens_text_covers_complete_with_helpers_counting_not_known_and_non_agents() {
        let sample = TokenTotals {
            input: 200_000,
            cache_write: 1_200_000,
            cache_read: 39_300_000,
            output: 500_000,
        };
        let complete = facts_with(Some(sample), true);

        // Main session only: 41.2M total, 1.9M new (input + cache_write + output).
        assert_eq!(
            format_session_tokens(PanelKind::Claude, Some(&complete), None).as_deref(),
            Some("41.2M (1.9M new)")
        );
        assert_eq!(
            format_session_tokens(PanelKind::Codex, Some(&complete), None).as_deref(),
            Some("41.2M (1.9M new)")
        );

        // Main session with helper tokens.
        assert_eq!(
            format_session_tokens(PanelKind::Claude, Some(&complete), Some("12.0M")).as_deref(),
            Some("41.2M (1.9M new) and helpers 12.0M")
        );

        // While the incremental scan is still running.
        let counting = facts_with(Some(sample), false);
        assert_eq!(
            format_session_tokens(PanelKind::Claude, Some(&counting), Some("12.0M")).as_deref(),
            Some("counting")
        );
        let counting_before_first_usage = facts_with(Some(TokenTotals::ZERO), false);
        assert_eq!(
            format_session_tokens(PanelKind::Codex, Some(&counting_before_first_usage), None).as_deref(),
            Some("counting")
        );

        // Claude/Codex with no facts or no usage records in the file.
        assert_eq!(
            format_session_tokens(PanelKind::Claude, None, None).as_deref(),
            Some("not known")
        );
        let no_usage = facts_with(None, true);
        assert_eq!(
            format_session_tokens(PanelKind::Codex, Some(&no_usage), None).as_deref(),
            Some("not known")
        );

        // Unsupported agent kinds always report not known.
        for kind in [
            PanelKind::Agy,
            PanelKind::Pi,
            PanelKind::OpenCode,
            PanelKind::KiloCode,
            PanelKind::Grok,
        ] {
            assert_eq!(
                format_session_tokens(kind, Some(&complete), Some("12.0M")).as_deref(),
                Some("not known"),
                "{kind:?}"
            );
        }

        // Non-agent panels omit the Tokens pair.
        for kind in [
            PanelKind::Shell,
            PanelKind::Ssh,
            PanelKind::Browser,
            PanelKind::Device,
            PanelKind::Command,
        ] {
            assert_eq!(format_session_tokens(kind, Some(&complete), None), None, "{kind:?}");
        }

        // DetailsPair metadata.
        let pair = session_tokens_details_pair(PanelKind::Claude, Some(&complete), Some("12.0M")).expect("pair");
        assert_eq!(pair.label, "Tokens");
        assert_eq!(pair.value, "41.2M (1.9M new) and helpers 12.0M");
        assert!(!pair.warns && !pair.note && !pair.multiline);
        assert!(pair.tooltip.is_some());
    }
}
