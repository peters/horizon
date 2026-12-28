//! Context readout of an agent panel: the context size of the agent's last request, and the word `cold` when the
//! prompt cache lifetime of that request ended. A message to an agent with a cold cache writes the whole context
//! to the cache again, so a large cold context is the costly case that the readout makes visible.

use std::collections::HashMap;
use std::time::Duration;

use egui::Color32;
use horizon_core::agent_work::{AgentContextUse, PanelGitFacts};

use super::warning::warning_color;
use crate::theme;

pub(super) const CONTEXT_FONT_SIZE: f32 = 10.5;

/// The wall clock in Unix milliseconds, the time base of a context readout.
#[must_use]
pub(in crate::app) fn unix_now_ms() -> u64 {
    u64::try_from(horizon_core::current_unix_millis()).unwrap_or(0)
}

/// The readout of one panel in the title bar for one frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app) struct ContextChip<'a> {
    pub text: &'a str,
    pub cold: bool,
}

/// The texts of one panel's readout, made when its facts change so that no frame formats them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct ContextReadout {
    context: AgentContextUse,
    warm_text: String,
    cold_text: String,
}

impl ContextReadout {
    #[must_use]
    pub(in crate::app) fn new(context: AgentContextUse) -> Self {
        let warm_text = format_context_tokens(context.context_tokens);
        let cold_text = format!("{warm_text} cold");
        Self {
            context,
            warm_text,
            cold_text,
        }
    }

    /// The readout of a mirrored panel from the two values of its panel summary, where `0` means that the home
    /// does not know the value. `None` when the home sent no size.
    #[must_use]
    pub(in crate::app) fn from_sync(context_tokens: u64, cache_expires_at_ms: u64) -> Option<Self> {
        (context_tokens > 0).then(|| {
            Self::new(AgentContextUse {
                context_tokens,
                cache_expires_at_ms: (cache_expires_at_ms > 0).then_some(cache_expires_at_ms),
            })
        })
    }

    /// The title bar text at `now_ms`.
    #[must_use]
    pub(in crate::app) fn chip(&self, now_ms: u64) -> ContextChip<'_> {
        let cold = self.context.cache_ended(now_ms);
        ContextChip {
            text: if cold { &self.cold_text } else { &self.warm_text },
            cold,
        }
    }

    /// How long the cache stays warm after `now_ms`, so the caller can ask for one repaint when it ends.
    #[must_use]
    pub(in crate::app) fn warm_time_left(&self, now_ms: u64) -> Option<Duration> {
        let end = self.context.cache_expires_at_ms?;
        (end > now_ms).then(|| Duration::from_millis(end - now_ms))
    }

    /// The value of the `Context` pair in the Details drawer at `now_ms`.
    #[must_use]
    pub(in crate::app) fn details_value(&self, now_ms: u64) -> String {
        let size = &self.warm_text;
        match self.context.cache_expires_at_ms {
            None => format!("{size} tokens"),
            Some(end) if now_ms >= end => {
                format!("{size} tokens, prompt cache ended {} ago", format_span(now_ms - end))
            }
            Some(end) => format!("{size} tokens, prompt cache warm for {}", format_span(end - now_ms)),
        }
    }
}

/// The explanation of the `Context` pair in the Details drawer.
pub(in crate::app) const CONTEXT_DETAILS_TOOLTIP: &str = "The context size of the agent's last request. After the prompt cache ends, the next message writes the whole \
     context to the cache again.";

/// The readouts of the panels whose facts hold a context use, keyed by panel local id.
#[must_use]
pub(in crate::app) fn context_readouts(facts: &HashMap<String, PanelGitFacts>) -> HashMap<String, ContextReadout> {
    facts
        .iter()
        .filter_map(|(local_id, facts)| Some((local_id.clone(), ContextReadout::new(facts.context_use?))))
        .collect()
}

/// `FG_DIM` while the cache is warm; the caution yellow, kept readable on the head fill, when it is cold.
#[must_use]
pub(super) fn context_color(cold: bool) -> Color32 {
    if !cold {
        return theme::FG_DIM();
    }
    warning_color(theme::PANEL_BG_ALT())
}

/// `850`, `231k`, `1.2M` or `1.2B`: three digits or fewer, because the readout shows a size and not a count to compare.
pub(super) fn format_context_tokens(tokens: u64) -> String {
    if tokens < 1_000 {
        tokens.to_string()
    } else if tokens < 999_500 {
        format!("{}k", tokens.saturating_add(500) / 1_000)
    } else if tokens < 999_500_000 {
        let tenths = tokens.saturating_add(50_000) / 100_000;
        format!("{}.{}M", tenths / 10, tenths % 10)
    } else {
        let tenths = tokens.saturating_add(50_000_000) / 100_000_000;
        format!("{}.{}B", tenths / 10, tenths % 10)
    }
}

pub(super) fn format_span(millis: u64) -> String {
    let minutes = millis / 60_000;
    if minutes < 1 {
        "less than 1 min".to_owned()
    } else if minutes < 60 {
        format!("{minutes} min")
    } else if minutes < 48 * 60 {
        format!("{} h", minutes / 60)
    } else {
        format!("{} days", minutes / (24 * 60))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const END_MS: u64 = 1_796_904_300_000;

    fn readout(tokens: u64, end: Option<u64>) -> ContextReadout {
        ContextReadout::new(AgentContextUse {
            context_tokens: tokens,
            cache_expires_at_ms: end,
        })
    }

    #[test]
    fn sizes_use_three_digits_or_fewer() {
        for (tokens, text) in [
            (0, "0"),
            (850, "850"),
            (1_000, "1k"),
            (230_677, "231k"),
            (999_499, "999k"),
            (999_500, "1.0M"),
            (1_234_000, "1.2M"),
        ] {
            assert_eq!(format_context_tokens(tokens), text);
        }
    }

    #[test]
    fn the_chip_turns_cold_when_the_cache_ends_and_asks_for_no_repaint_after_that() {
        let warm = readout(230_677, Some(END_MS));
        assert_eq!(
            warm.chip(END_MS - 1),
            ContextChip {
                text: "231k",
                cold: false
            }
        );
        assert_eq!(warm.warm_time_left(END_MS - 1_500), Some(Duration::from_millis(1_500)));
        assert_eq!(
            warm.chip(END_MS),
            ContextChip {
                text: "231k cold",
                cold: true
            }
        );
        assert_eq!(warm.warm_time_left(END_MS), None);

        let unknown = readout(64_000, None);
        assert_eq!(
            unknown.chip(u64::MAX),
            ContextChip {
                text: "64k",
                cold: false
            }
        );
        assert_eq!(unknown.warm_time_left(0), None);
    }

    #[test]
    fn the_details_value_states_the_size_and_the_cache_state() {
        let known = readout(230_677, Some(END_MS));
        assert_eq!(
            known.details_value(END_MS - 150_000),
            "231k tokens, prompt cache warm for 2 min"
        );
        assert_eq!(
            known.details_value(END_MS + 20_000),
            "231k tokens, prompt cache ended less than 1 min ago"
        );
        assert_eq!(
            known.details_value(END_MS + 3 * 3_600_000),
            "231k tokens, prompt cache ended 3 h ago"
        );
        assert_eq!(readout(64_000, None).details_value(END_MS), "64k tokens");
    }

    #[test]
    fn a_mirrored_panel_gets_its_readout_from_the_summary_values() {
        assert_eq!(ContextReadout::from_sync(0, END_MS), None);
        assert_eq!(
            ContextReadout::from_sync(230_677, END_MS),
            Some(readout(230_677, Some(END_MS)))
        );
        assert_eq!(ContextReadout::from_sync(46_965, 0), Some(readout(46_965, None)));
    }

    #[test]
    fn only_panels_with_a_context_use_get_a_readout() {
        let mut facts = HashMap::new();
        facts.insert(
            "with".to_owned(),
            PanelGitFacts {
                context_use: Some(AgentContextUse {
                    context_tokens: 5_000,
                    cache_expires_at_ms: None,
                }),
                ..PanelGitFacts::default()
            },
        );
        facts.insert("without".to_owned(), PanelGitFacts::default());
        let readouts = context_readouts(&facts);
        assert_eq!(readouts.len(), 1);
        assert_eq!(readouts["with"].chip(0).text, "5k");
    }
}
