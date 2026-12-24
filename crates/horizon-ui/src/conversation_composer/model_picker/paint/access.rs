//! A route to the program's own controls. This page never selects a mode.

use egui::{RichText, Ui};
use horizon_conversation::AgentKind;
use horizon_conversation::reader::input_field::AgentModeLabel;

use super::{ComposerProps, RowHighlight, show_link_card};
use crate::theme;

fn terminal_label(props: &ComposerProps<'_>) -> Option<&'static str> {
    if props.agent_kind != Some(AgentKind::Claude) {
        return None;
    }
    Some(match props.terminal_mode? {
        AgentModeLabel::Manual => "Terminal shows Manual.",
        AgentModeLabel::Auto => "Terminal shows Auto.",
        AgentModeLabel::Plan => "Terminal shows Plan.",
    })
}

pub(super) fn show(ui: &mut Ui, props: &ComposerProps<'_>) -> bool {
    let instructions = match props.agent_kind {
        Some(AgentKind::Codex) => {
            "At an empty, idle Codex prompt, use /status to check access or /permissions to see available choices."
        }
        Some(AgentKind::Claude) => {
            "Check the mode below the idle prompt. Shift+Tab can change access immediately or approve an open plan."
        }
        _ => "Check the settings available in the agent's own terminal.",
    };
    ui.label(RichText::new("Access unknown").size(13.0).strong().color(theme::FG()));
    if let Some(label) = terminal_label(props) {
        ui.label(RichText::new(label).size(12.5).color(theme::FG_SOFT()));
    }
    ui.label(RichText::new(instructions).size(12.5).color(theme::FG_SOFT()));
    let clicked = show_link_card(ui, "Open Terminal", None, RowHighlight::On, !props.model_change_pending);
    ui.label(
        RichText::new("Choose Conversation to return to your draft.")
            .size(11.5)
            .color(theme::FG_DIM()),
    );
    clicked
}
