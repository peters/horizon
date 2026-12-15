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
    /// The previous screen survives at the top after a terminal clear.
    RetainedScreen { first_new_line: u64 },
    /// The source cannot tell whether rows were dropped.
    #[default]
    Unknown,
}

impl HistoryStart {
    pub(super) fn screen_break_before(self, blocks: &[horizon_conversation::Block], index: usize) -> bool {
        let Self::RetainedScreen { first_new_line } = self else {
            return false;
        };
        let Some([before, after]) = blocks.get(index.saturating_sub(1)..=index) else {
            return false;
        };
        before.id.line() < first_new_line
            && first_new_line == after.id.line()
            && !matches!(before.body, horizon_conversation::BlockBody::Divider(_))
            && !matches!(after.body, horizon_conversation::BlockBody::Divider(_))
    }
}

/// The status row at the top of the conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TopStatus {
    /// The reader can scroll up for the previous page.
    EarlierAvailable,
    /// An older page request is pending.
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
            Self::EarlierAvailable => "Scroll up for earlier messages",
            Self::Loading => "Loading earlier messages…",
            Self::StartOfConversation => "Start of conversation",
            Self::EarlierNotKept => "Earlier messages are no longer kept",
            Self::NoEarlier => "No earlier messages",
        }
    }

    pub(super) const fn compact_label(self) -> Option<&'static str> {
        match self {
            Self::EarlierAvailable => Some("Scroll up"),
            Self::Loading => Some("Loading…"),
            _ => None,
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
    if !input.paging_supported {
        return None;
    }
    if input.loading_older {
        return Some(TopStatus::Loading);
    }
    if input.has_more_above {
        return Some(TopStatus::EarlierAvailable);
    }
    if input.is_empty {
        return None;
    }
    Some(match input.start {
        HistoryStart::Proven => TopStatus::StartOfConversation,
        HistoryStart::RowsDropped | HistoryStart::RetainedScreen { .. } => TopStatus::EarlierNotKept,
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
    fn top_status_distinguishes_available_and_pending_history() {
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
            assert_eq!(top_status(more), Some(TopStatus::EarlierAvailable));
            assert_eq!(top_status(loading), Some(TopStatus::Loading));
            assert_eq!(
                top_status(TopStatusInput {
                    loading_older: true,
                    ..more
                }),
                Some(TopStatus::Loading)
            );
            assert_eq!(
                top_status(TopStatusInput {
                    paging_supported: false,
                    ..more
                }),
                None
            );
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
            (
                HistoryStart::RetainedScreen { first_new_line: 20 },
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
    fn retained_screen_break_paints_between_messages_without_moving_them() {
        use egui::{Pos2, RawInput, Rect, Vec2};
        use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocumentBuilder, Node};

        use crate::conversation_view::tests::{find_painted_galley, plain, test_ctx};
        use crate::conversation_view::{ConversationView, ConversationViewOptions};
        use crate::test_egui::{DiscardTextures as _, with_theme};
        use crate::theme::ResolvedTheme;

        let mut builder = ConversationDocumentBuilder::new(1).has_conversation_form(true);
        for (line, body) in [
            (10, BlockBody::Agent(vec![Node::Paragraph(vec![plain("Old reply")])])),
            (20, BlockBody::Person(vec![Node::Paragraph(vec![plain("New prompt")])])),
        ] {
            builder
                .push_block(Block {
                    id: BlockId::new(line),
                    body,
                })
                .expect("block");
        }
        let doc = builder.build();
        for theme in [ResolvedTheme::Dark, ResolvedTheme::Light] {
            let _guard = with_theme(theme);
            let ctx = test_ctx();
            let mut view = ConversationView::new(783);
            let mut render = |start| {
                let output = ctx
                    .run_ui(
                        RawInput {
                            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(480.0, 440.0))),
                            ..RawInput::default()
                        },
                        |ui| {
                            let _ = view.show(
                                ui,
                                &doc,
                                ConversationViewOptions {
                                    history_start: start,
                                    history_paging_supported: true,
                                    ..ConversationViewOptions::default()
                                },
                            );
                        },
                    )
                    .discard_textures();
                let has = |label| find_painted_galley(&output.shapes, label).is_some();
                assert!(has("Old reply") && has("New prompt"));
                assert!(!has("Start of conversation"));
                (view.virtual_list.slots()[1].y_start, has("Screen cleared"))
            };
            let _ = render(HistoryStart::RowsDropped);
            let (top, shown) = render(HistoryStart::RowsDropped);
            assert!(!shown);
            assert_eq!(render(HistoryStart::RetainedScreen { first_new_line: 20 }), (top, true));
            for first_new_line in [10, 14, 21] {
                assert_eq!(render(HistoryStart::RetainedScreen { first_new_line }), (top, false));
            }
            assert_eq!(render(HistoryStart::Unknown), (top, false));
        }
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
