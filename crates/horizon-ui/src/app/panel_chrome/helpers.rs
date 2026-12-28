//! Cached Details drawer readout for the helpers (subagents) of an agent session.
//!
//! Built on the UI thread only when the background attention worker publishes a changed
//! [`SessionHelpers`] map, so frames with a closed Details drawer do no per-frame work.

use std::collections::HashMap;
use std::fmt::Write as _;

use horizon_core::agent_work::{HelperState, SessionHelpers};

use super::context::{format_context_tokens, format_span};
use super::details::DetailsPair;

/// Maximum running or unknown helper lines rendered inside the Details drawer.
const MAX_DRAWER_ACTIVE_HELPERS: usize = 8;

/// Step of the shown activity time. A helper writes many times each second, and each new value asks for a frame.
const ACTIVITY_STEP_MS: u64 = 15_000;

/// Explanation tooltip on the `Helpers` section of the Details drawer.
pub(in crate::app) const HELPERS_DETAILS_TOOLTIP: &str =
    "Subagents started by this session, with their live state, last activity, and token totals.";

#[derive(Clone, Debug, PartialEq, Eq)]
struct CachedActiveHelper {
    name: String,
    tokens_text: Option<String>,
    state: HelperState,
    last_activity_ms: u64,
}

/// Pre-computed Details drawer model for one panel's helpers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct HelpersReadout {
    summary_line: String,
    active_rows: Vec<CachedActiveHelper>,
    extra_active: usize,
    ended_only_pair: Option<DetailsPair>,
    total_tokens_text: Option<String>,
}

impl HelpersReadout {
    /// Builds a cached readout from `helpers`, returning `None` when the session has none.
    #[must_use]
    pub(in crate::app) fn from_session_helpers(helpers: &SessionHelpers) -> Option<Self> {
        if helpers.is_empty() {
            return None;
        }
        let running_count = helpers.running_count();
        let unknown_count = helpers.unknown_count();
        let ended_count = helpers.ended_count;
        let ended_tokens_text =
            (!helpers.ended_tokens.is_zero()).then(|| format_context_tokens(helpers.ended_tokens.total()));

        let mut parts: Vec<String> = Vec::with_capacity(3);
        if running_count == 1 {
            parts.push("1 runs now".to_owned());
        } else if running_count > 1 {
            parts.push(format!("{running_count} run now"));
        }
        if unknown_count > 0 {
            parts.push(format!("{unknown_count} unknown"));
        }
        if ended_count > 0 {
            match &ended_tokens_text {
                Some(tokens) => parts.push(format!("{ended_count} ended ({tokens})")),
                None => parts.push(format!("{ended_count} ended")),
            }
        }
        let mut summary_line = parts.join(", ");
        if !helpers.complete {
            if !summary_line.is_empty() {
                summary_line.push_str(", ");
            }
            summary_line.push_str("reading…");
        }

        let mut active_rows = Vec::new();
        let mut total_active = 0usize;
        for row in &helpers.rows {
            if !matches!(row.state, HelperState::Running | HelperState::Unknown) {
                continue;
            }
            total_active += 1;
            if active_rows.len() < MAX_DRAWER_ACTIVE_HELPERS {
                let tokens_text = row
                    .tokens
                    .filter(|t| !t.is_zero())
                    .map(|t| format_context_tokens(t.total()));
                active_rows.push(CachedActiveHelper {
                    name: row.name.clone(),
                    tokens_text,
                    state: row.state,
                    last_activity_ms: row.last_activity_ms - row.last_activity_ms % ACTIVITY_STEP_MS,
                });
            }
        }
        let extra_active = total_active.saturating_sub(active_rows.len());
        let ended_only_pair = active_rows.is_empty().then(|| DetailsPair {
            tooltip: Some(HELPERS_DETAILS_TOOLTIP.to_owned()),
            ..DetailsPair::plain("Helpers", summary_line.clone())
        });

        let total_helper_tokens = helpers.total_tokens().total();
        let total_tokens_text = (total_helper_tokens > 0).then(|| format_context_tokens(total_helper_tokens));

        Some(Self {
            summary_line,
            active_rows,
            extra_active,
            ended_only_pair,
            total_tokens_text,
        })
    }

    /// Compact formatted total tokens across all running, unknown, and ended helpers.
    #[must_use]
    pub(in crate::app) fn total_tokens_text(&self) -> Option<&str> {
        self.total_tokens_text.as_deref()
    }

    /// Returns the Details drawer pair for this readout at `now_ms`.
    #[must_use]
    pub(in crate::app) fn details_pair(&self, now_ms: u64) -> DetailsPair {
        if let Some(pair) = &self.ended_only_pair {
            return pair.clone();
        }
        let mut text = String::with_capacity(self.summary_line.len() + self.active_rows.len() * 48);
        text.push_str(&self.summary_line);
        for row in &self.active_rows {
            text.push('\n');
            text.push_str(&row.name);
            if let Some(tokens) = &row.tokens_text {
                let _ = write!(&mut text, " · {tokens}");
            }
            let span = format_span(now_ms.saturating_sub(row.last_activity_ms));
            match row.state {
                HelperState::Running => {
                    let _ = write!(&mut text, " · {span} ago");
                }
                HelperState::Unknown => {
                    let _ = write!(&mut text, " · no sign for {span}");
                }
                HelperState::Ended => {}
            }
        }
        if self.extra_active > 0 {
            let _ = write!(&mut text, "\n+{} more", self.extra_active);
        }
        DetailsPair {
            tooltip: Some(HELPERS_DETAILS_TOOLTIP.to_owned()),
            multiline: true,
            ..DetailsPair::plain("Helpers", text)
        }
    }
}

/// Builds cached Details drawer readouts for all panels that have observed helpers.
#[must_use]
pub(in crate::app) fn helpers_readouts(helpers: &HashMap<String, SessionHelpers>) -> HashMap<String, HelpersReadout> {
    helpers
        .iter()
        .filter_map(|(local_id, session_helpers)| {
            Some((local_id.clone(), HelpersReadout::from_session_helpers(session_helpers)?))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use horizon_core::agent_work::{HelperState, SessionHelper, SessionHelpers, TokenTotals};

    use super::*;

    const NOW_MS: u64 = 1_796_904_000_000;

    fn helper(id: &str, name: &str, state: HelperState, age_ms: u64, total_tokens: Option<u64>) -> SessionHelper {
        SessionHelper {
            id: id.to_owned(),
            name: name.to_owned(),
            kind: "Explore".to_owned(),
            model: None,
            state,
            started_at_ms: None,
            last_activity_ms: NOW_MS.saturating_sub(age_ms),
            tokens: total_tokens.map(|input| TokenTotals {
                input,
                ..TokenTotals::ZERO
            }),
        }
    }

    #[test]
    fn empty_helpers_produce_no_readout() {
        let empty = SessionHelpers {
            rows: Vec::new(),
            ended_count: 0,
            ended_tokens: TokenTotals::ZERO,
            complete: true,
        };
        assert_eq!(HelpersReadout::from_session_helpers(&empty), None);
    }

    #[test]
    fn running_unknown_and_ended_helpers_format_names_ages_and_tokens() {
        let helpers = SessionHelpers {
            rows: vec![
                helper("a1", "Check parser", HelperState::Running, 2 * 60_000, Some(42_100)),
                helper("a2", "Run tests", HelperState::Running, 20_000, None),
                helper("a3", "Old worker", HelperState::Unknown, 2 * 3_600_000, Some(180_000)),
            ],
            ended_count: 18,
            ended_tokens: TokenTotals {
                input: 1_234_000,
                ..TokenTotals::ZERO
            },
            complete: true,
        };
        let readout = HelpersReadout::from_session_helpers(&helpers).expect("readout");
        let pair = readout.details_pair(NOW_MS);
        assert_eq!(pair.label, "Helpers");
        assert!(pair.multiline);
        assert!(!pair.warns);
        // 42_100 + 180_000 + 1_234_000 = 1_456_100 -> 1.5M.
        assert_eq!(readout.total_tokens_text(), Some("1.5M"));
        assert_eq!(
            pair.value,
            "2 run now, 1 unknown, 18 ended (1.2M)\n\
             Check parser · 42k · 2 min ago\n\
             Run tests · less than 1 min ago\n\
             Old worker · 180k · no sign for 2 h"
        );
    }

    #[test]
    fn frequent_activity_of_a_helper_changes_the_readout_only_once_in_each_step() {
        let readout = |age_ms| {
            HelpersReadout::from_session_helpers(&SessionHelpers {
                rows: vec![helper("a1", "Check parser", HelperState::Running, age_ms, None)],
                ended_count: 0,
                ended_tokens: TokenTotals::ZERO,
                complete: true,
            })
        };
        assert_eq!(readout(14_500), readout(500));
        assert_ne!(readout(15_500), readout(500));
    }

    #[test]
    fn ended_only_helpers_produce_a_cached_single_line_pair() {
        let helpers = SessionHelpers {
            rows: vec![helper("e1", "Done", HelperState::Ended, 600_000, Some(1_200_000))],
            ended_count: 18,
            ended_tokens: TokenTotals {
                input: 1_200_000,
                ..TokenTotals::ZERO
            },
            complete: true,
        };
        let readout = HelpersReadout::from_session_helpers(&helpers).expect("readout");
        let pair = readout.details_pair(NOW_MS);
        assert_eq!(pair.label, "Helpers");
        assert!(!pair.multiline);
        // Ended row in `rows` must not be double-counted on top of `ended_tokens`.
        assert_eq!(readout.total_tokens_text(), Some("1.2M"));
        assert_eq!(pair.value, "18 ended (1.2M)");
    }

    #[test]
    fn incomplete_scan_marks_reading_and_caps_active_lines() {
        let rows = (0..10)
            .map(|i| {
                helper(
                    &format!("r{i}"),
                    &format!("Worker {i}"),
                    HelperState::Running,
                    60_000,
                    None,
                )
            })
            .collect();
        let helpers = SessionHelpers {
            rows,
            ended_count: 0,
            ended_tokens: TokenTotals::ZERO,
            complete: false,
        };
        let readout = HelpersReadout::from_session_helpers(&helpers).expect("readout");
        let pair = readout.details_pair(NOW_MS);
        assert!(pair.value.starts_with("10 run now, reading…\n"));
        assert!(pair.value.ends_with("\n+2 more"));
    }
}
