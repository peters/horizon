//! Decision for the one static status row at the top of the conversation.

/// What the view knows about the first loaded line when no older history
/// can load above it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HistoryStart {
    /// The source kept each row since the conversation started, so the first
    /// loaded line is the true start.
    Proven,
    /// The source dropped rows above the first loaded line.
    RowsDropped,
    /// The source cannot tell whether rows were dropped.
    #[default]
    Unknown,
}

/// The status row at the top of the conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TopStatus {
    /// Older history remains above or a load is in flight.
    Loading,
    /// The first loaded line is the true start of the conversation.
    StartOfConversation,
    /// Older messages existed and the source no longer keeps them.
    EarlierNotKept,
    /// Nothing older can load, and the view cannot prove why.
    NoEarlier,
}

impl TopStatus {
    /// The exact text of the row.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Loading => "Loading earlier messages…",
            Self::StartOfConversation => "Start of conversation",
            Self::EarlierNotKept => "Earlier messages are no longer kept",
            Self::NoEarlier => "No earlier messages",
        }
    }
}

/// Facts of one frame that select the top status row.
#[derive(Clone, Copy, Debug)]
pub struct TopStatusInput {
    /// Whether the source of the panel can page older history.
    pub paging_supported: bool,
    /// Whether the document has no blocks.
    pub is_empty: bool,
    /// Whether older history remains above the first loaded line.
    pub has_more_above: bool,
    /// Whether a load of older history is in flight.
    pub loading_older: bool,
    /// What the source knows about the first loaded line.
    pub start: HistoryStart,
}

/// Select the top status row, or `None` when the top shows no row.
///
/// `"Start of conversation"` needs a proof: without one the row never claims
/// the true start.
#[must_use]
pub const fn top_status(input: TopStatusInput) -> Option<TopStatus> {
    if input.has_more_above || input.loading_older {
        return Some(TopStatus::Loading);
    }
    if !input.paging_supported || input.is_empty {
        return None;
    }
    Some(match input.start {
        HistoryStart::Proven => TopStatus::StartOfConversation,
        HistoryStart::RowsDropped => TopStatus::EarlierNotKept,
        HistoryStart::Unknown => TopStatus::NoEarlier,
    })
}

#[cfg(test)]
mod tests {
    use super::{HistoryStart, TopStatus, TopStatusInput, top_status};

    const AT_TOP: TopStatusInput = TopStatusInput {
        paging_supported: true,
        is_empty: false,
        has_more_above: false,
        loading_older: false,
        start: HistoryStart::Unknown,
    };

    #[test]
    fn top_status_shows_loading_while_history_remains_or_loads() {
        for start in [HistoryStart::Proven, HistoryStart::RowsDropped, HistoryStart::Unknown] {
            let more = TopStatusInput {
                has_more_above: true,
                start,
                ..AT_TOP
            };
            let loading = TopStatusInput {
                loading_older: true,
                start,
                ..AT_TOP
            };
            assert_eq!(top_status(more), Some(TopStatus::Loading));
            assert_eq!(top_status(loading), Some(TopStatus::Loading));
        }
    }

    #[test]
    fn top_status_claims_the_start_only_with_a_proof() {
        let cases = [
            (
                HistoryStart::Proven,
                TopStatus::StartOfConversation,
                "Start of conversation",
            ),
            (
                HistoryStart::RowsDropped,
                TopStatus::EarlierNotKept,
                "Earlier messages are no longer kept",
            ),
            (HistoryStart::Unknown, TopStatus::NoEarlier, "No earlier messages"),
        ];
        for (start, status, label) in cases {
            assert_eq!(top_status(TopStatusInput { start, ..AT_TOP }), Some(status));
            assert_eq!(status.label(), label);
        }
        assert_eq!(TopStatus::Loading.label(), "Loading earlier messages…");
    }

    #[test]
    fn top_status_shows_no_row_without_paging_or_without_blocks() {
        for start in [HistoryStart::Proven, HistoryStart::RowsDropped, HistoryStart::Unknown] {
            let unsupported = TopStatusInput {
                paging_supported: false,
                start,
                ..AT_TOP
            };
            let empty = TopStatusInput {
                is_empty: true,
                start,
                ..AT_TOP
            };
            assert_eq!(top_status(unsupported), None);
            assert_eq!(top_status(empty), None);
        }
    }
}
