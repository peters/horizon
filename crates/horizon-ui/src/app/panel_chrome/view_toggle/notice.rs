//! Notices and tooltips for a panel that falls back to the terminal.

use std::sync::Arc;

use egui::{FontId, Galley, Painter};
use horizon_core::{ConversationFallback, PanelView, ShortcutBinding};

use super::ViewToggleChrome;
use crate::app::util::primary_shortcut_label;
use crate::theme;

pub(super) const FALLBACK_REASON_FONT_SIZE: f32 = 11.5;
const FALLBACK_REASON_MIN_WIDTH: f32 = 24.0;

const fn approval_notice(input_blocked: bool) -> &'static str {
    if input_blocked {
        "· The agent asks for an approval. Terminal input needs Full access."
    } else {
        "· The agent asks for an approval. Answer in the terminal."
    }
}

const fn unavailable_notice(input_blocked: bool) -> &'static str {
    if input_blocked {
        "· Check Terminal. Terminal input needs Full access."
    } else {
        "· Check Terminal. If a question is open, answer it there."
    }
}

/// Concise inline reason painted beside the `Terminal` tab during an automatic
/// fallback so the user sees both which view is shown and why.
#[must_use]
pub(super) const fn fallback_inline_reason(
    active_view: PanelView,
    fallback: Option<ConversationFallback>,
    input_blocked: bool,
) -> Option<&'static str> {
    if !matches!(active_view, PanelView::Conversation) {
        return None;
    }
    match fallback {
        Some(ConversationFallback::AlternateScreen) => Some("· Full-screen app"),
        Some(ConversationFallback::NoConversationForm) => Some("· No conversation yet"),
        Some(ConversationFallback::NotBuiltYet) => Some("· Starting…"),
        Some(ConversationFallback::Unavailable) => Some(unavailable_notice(input_blocked)),
        Some(ConversationFallback::AgentExited) => Some("· Ended"),
        Some(ConversationFallback::ApprovalOpen) => Some(approval_notice(input_blocked)),
        Some(ConversationFallback::NotAnAgent) | None => None,
    }
}

pub(super) fn layout(painter: &Painter, state: ViewToggleChrome, boost: f32, available: f32) -> Option<Arc<Galley>> {
    let reason = fallback_inline_reason(state.active_view, state.fallback, state.input_blocked)?;
    if available < FALLBACK_REASON_MIN_WIDTH * boost {
        return None;
    }
    let font = FontId::proportional(FALLBACK_REASON_FONT_SIZE * boost);
    // Keep complete words between the tabs and the tools. Both tabs retain the full explanation.
    let labels = match state.fallback {
        Some(ConversationFallback::ApprovalOpen) => [reason, "· Approval needed", "· Approval"],
        Some(ConversationFallback::Unavailable) => [reason, "· Check Terminal", "· Unavailable"],
        _ => return Some(painter.layout_no_wrap(reason.to_owned(), font, theme::FG_DIM())),
    };
    labels
        .into_iter()
        .map(|text| painter.layout_no_wrap(text.to_owned(), font.clone(), theme::FG_SOFT()))
        .find(|galley| galley.size().x.ceil() <= available)
}

/// Lazily format the tooltip for one segment when hovered.
pub(in crate::app) fn segment_tooltip(
    segment: PanelView,
    fallback: Option<ConversationFallback>,
    shortcut: Option<ShortcutBinding>,
    input_blocked: bool,
) -> String {
    let key_suffix = shortcut.map_or_else(String::new, |binding| {
        format!(" ({})", binding.display_label(primary_shortcut_label()))
    });
    if fallback == Some(ConversationFallback::Unavailable) {
        let notice = unavailable_notice(input_blocked);
        return match segment {
            PanelView::Conversation => format!("Conversation view{key_suffix} is unavailable. {notice}"),
            PanelView::Terminal => format!("Terminal view{key_suffix} opened automatically. {notice}"),
        };
    }
    if fallback == Some(ConversationFallback::ApprovalOpen) {
        let notice = approval_notice(input_blocked);
        return match segment {
            PanelView::Conversation => {
                format!("Conversation view{key_suffix} {notice} Conversation resumes when the prompt closes.")
            }
            PanelView::Terminal => format!("Terminal view{key_suffix} {notice} This view opened automatically."),
        };
    }
    match segment {
        PanelView::Conversation => match fallback {
            Some(ConversationFallback::AlternateScreen) => {
                format!("Conversation view{key_suffix}. Showing terminal while a full-screen program is active.")
            }
            Some(ConversationFallback::NoConversationForm) => {
                format!("Conversation view{key_suffix}. Showing terminal because no conversation was found.")
            }
            Some(ConversationFallback::NotBuiltYet) => {
                format!("Conversation view{key_suffix}. Showing terminal while conversation view starts.")
            }
            Some(ConversationFallback::AgentExited) => {
                format!("Conversation view{key_suffix}. Showing terminal because this agent ended.")
            }
            _ => format!("Conversation view{key_suffix}"),
        },
        PanelView::Terminal => match fallback {
            Some(ConversationFallback::AlternateScreen) => {
                format!("Terminal view{key_suffix}. Shown automatically while a full-screen program is active.")
            }
            Some(ConversationFallback::NoConversationForm) => {
                format!("Terminal view{key_suffix}. Shown automatically because no conversation was found.")
            }
            Some(ConversationFallback::NotBuiltYet) => {
                format!("Terminal view{key_suffix}. Shown automatically while conversation view starts.")
            }
            Some(ConversationFallback::AgentExited) => {
                format!("Terminal view{key_suffix}. Shown automatically because this agent ended.")
            }
            _ => format!("Terminal view{key_suffix}"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_egui::DiscardTextures;

    #[test]
    fn approval_notice_fits_the_space_between_tabs_and_tools() {
        let ctx = egui::Context::default();
        let state = ViewToggleChrome {
            active_view: PanelView::Conversation,
            fallback: Some(ConversationFallback::ApprovalOpen),
            input_blocked: false,
            conv_hovered: false,
            term_hovered: false,
            accent: egui::Color32::WHITE,
            reason_min_x: 0.0,
            reason_max_x: 0.0,
        };
        let _ = ctx
            .run_ui(egui::RawInput::default(), |ui| {
                for (fallback, medium, short) in [
                    (ConversationFallback::ApprovalOpen, "· Approval needed", "· Approval"),
                    (ConversationFallback::Unavailable, "· Check Terminal", "· Unavailable"),
                ] {
                    for blocked in [false, true] {
                        let state = ViewToggleChrome {
                            fallback: Some(fallback),
                            input_blocked: blocked,
                            ..state
                        };
                        let long = fallback_inline_reason(state.active_view, state.fallback, blocked).expect("notice");
                        for boost in [1.0, 1.5] {
                            let mut available = 640.0 * boost;
                            for expected in [long, medium, short] {
                                let label = layout(ui.painter(), state, boost, available).expect("complete label");
                                assert_eq!(label.text(), expected);
                                assert!(label.size().x <= available);
                                available = label.size().x.ceil() - 1.0;
                            }
                            assert!(layout(ui.painter(), state, boost, available).is_none());
                        }
                    }
                }
            })
            .discard_textures();
    }

    #[test]
    fn question_fallback_explains_the_terminal_without_claiming_an_approval() {
        let fallback = Some(ConversationFallback::Unavailable);
        for blocked in [false, true] {
            let notice = fallback_inline_reason(PanelView::Conversation, fallback, blocked).expect("notice");
            assert!(notice.contains("Check Terminal"));
            assert!(!notice.contains("approval"));
            assert_eq!(notice.contains("If a question is open"), !blocked);
            assert_eq!(notice.contains("Full access"), blocked);
            for tab in [PanelView::Conversation, PanelView::Terminal] {
                assert!(segment_tooltip(tab, fallback, None, blocked).contains(notice));
            }
            assert_eq!(fallback_inline_reason(PanelView::Terminal, fallback, blocked), None);
        }
    }

    #[test]
    fn approval_tooltips_explain_recovery_and_respect_terminal_input_limits() {
        let approval = Some(ConversationFallback::ApprovalOpen);
        for blocked in [false, true] {
            let notice = fallback_inline_reason(PanelView::Conversation, approval, blocked).expect("notice");
            assert_eq!(notice.contains("Answer in the terminal"), !blocked);
            assert_eq!(notice.contains("Full access"), blocked);
            let conversation = segment_tooltip(PanelView::Conversation, approval, None, blocked);
            assert!(conversation.contains(notice));
            assert!(conversation.contains("when the prompt closes"));
            let terminal = segment_tooltip(PanelView::Terminal, approval, None, blocked);
            assert!(terminal.contains(notice));
            assert!(terminal.contains("automatically"));
            assert_eq!(fallback_inline_reason(PanelView::Terminal, approval, blocked), None);
        }
    }
}
