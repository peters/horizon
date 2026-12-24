//! The question card above the composer: the tabs, the title, the question
//! text, the options and the actions, and the card of a queued question.

use egui::{CornerRadius, FontId, Margin, RichText, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use horizon_conversation::{
    AgentKind, ComposerAction, ComposerError, Question, QuestionCardForm, QuestionTab, escape_untrusted_display_text,
};
use horizon_core::{CardNoticeTone, question_skip_refusal, question_submit_refusal};

use self::option::{OptionLook, show_question_option};
use super::card_space::{
    CardFrame, CardMeasure, keep_selected_choice_in_view, least_choice_height, show_card_body, show_card_choices,
    show_card_note,
};
use super::card_text::{card_size, title_galley};
use super::choice_confirm::{ChoiceMark, answers_choice};
use super::paint::{CTRL_SIZE, SECTION_GAP};
use crate::theme;
use crate::typeface::{Weight, format as typeface_format};

mod option;

const QUESTION_RADIUS: u8 = 12;

fn question_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(theme::BG_ELEVATED())
        .stroke(Stroke::new(1.0, theme::BORDER_STRONG()))
        .corner_radius(CornerRadius::same(QUESTION_RADIUS))
        .inner_margin(Margin::same(12))
}

fn show_question_title(ui: &mut Ui, question: &Question, most_rows: usize) {
    let title_job = egui::text::LayoutJob::single_section(
        question.title.clone(),
        typeface_format(&FontId::proportional(card_size(ui, 13.5)), theme::FG(), Weight::Bold),
    );
    ui.label(title_galley(ui, title_job, most_rows));
}

fn show_title_with_tabs(ui: &mut Ui, question: &Question, tabs: RichText) {
    // No buttons share this row. Its height comes from the two labels.
    let button_height = ui.spacing().interact_size.y;
    ui.spacing_mut().interact_size.y = 0.0;
    ui.horizontal(|ui| {
        let width = ui.available_width() * 0.4;
        ui.add_sized(vec2(width, 0.0), egui::Label::new(tabs).truncate());
        show_question_title(ui, question, 1);
    });
    ui.spacing_mut().interact_size.y = button_height;
}

/// Only the list scrolls. A timer redraw preserves the list position and
/// a pointer press belongs to this group, even if a new one has the same size.
pub(super) fn show_queued_card(
    ui: &mut Ui,
    card: CardFrame<'_>,
    question: &Question,
    enabled: bool,
    hint: Option<&str>,
    card_notice: Option<(&str, CardNoticeTone)>,
    actions: &mut Vec<ComposerAction>,
) -> CardMeasure {
    let mut measure = CardMeasure::default();
    let frame = question_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = SECTION_GAP;
        show_question_title(ui, question, card.title_rows);
        measure.body = show_card_body(ui, card, |ui| {
            for tab in &question.tabs {
                ui.label(
                    RichText::new(escape_untrusted_display_text(&tab.title))
                        .size(card_size(ui, 13.5))
                        .color(theme::FG()),
                );
            }
        });
        if let Some(seconds) = &question.prompt {
            ui.label(RichText::new(seconds).size(card_size(ui, 12.0)).color(theme::FG_DIM()));
        }
        ui.horizontal_wrapped(|ui| {
            let clicked = ui.push_id(("open_questions", card.key), |ui| {
                show_question_action_button(ui, "Answer", true, enabled).clicked()
            });
            if clicked.inner {
                actions.push(ComposerAction::OpenQueuedQuestions);
            }
            if let Some(hint) = hint {
                ui.label(RichText::new(hint).size(card_size(ui, 11.5)).color(theme::FG_SOFT()));
            }
        });
        show_card_note(ui, &mut measure, card_notice, 11.5);
    });
    measure.height = frame.response.rect.height();
    measure
}

/// Render the question answer card above the composer when the agent is
/// asking. The tabs, the title, the buttons and the note keep their height.
/// The question text and the choices scroll inside the heights of `card`.
pub(super) fn show_question_card(
    ui: &mut Ui,
    card: CardFrame<'_>,
    kind: Option<AgentKind>,
    question: &Question,
    enabled: bool,
    card_notice: Option<(&str, CardNoticeTone)>,
    actions: &mut Vec<ComposerAction>,
) -> CardMeasure {
    let mut measure = CardMeasure::for_question(question.multi_select);
    let has_prompt = question.prompt.as_deref().is_some_and(|prompt| !prompt.is_empty());
    let has_body = has_prompt || !question.review.is_empty();
    let has_choices = !question.options.is_empty();
    let has_action_row = has_choices && (question.multi_select || question.has_hidden_options());
    let gaps = 1
        + u8::from(!question.tabs.is_empty())
        + u8::from(has_body)
        + u8::from(has_action_row)
        + u8::from(card_notice.is_some());
    let passive_tabs =
        (card.compact && question.active_tab.is_none() && !question.tabs.is_empty()).then(|| static_tabs(ui, question));
    let layout = measure.fit_choice_frame(ui, question_frame(), card, has_choices, gaps, passive_tabs);
    let card = layout.frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = layout.gap;

        if let Some(tabs) = layout.joined_tabs {
            show_title_with_tabs(ui, question, tabs);
        } else {
            if !question.tabs.is_empty() {
                show_question_tabs(ui, question, enabled, actions);
            }
            show_question_title(ui, question, card.title_rows);
        }

        if has_body {
            measure.body = show_card_body(ui, card, |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                if let Some(prompt) = question.prompt.as_deref().filter(|prompt| !prompt.is_empty()) {
                    ui.label(RichText::new(prompt).size(card_size(ui, 12.5)).color(theme::FG_SOFT()));
                }
                for item in &question.review {
                    ui.label(
                        RichText::new(format!("{}: {}", item.question, item.answer))
                            .size(card_size(ui, 12.0))
                            .color(theme::FG_SOFT()),
                    );
                }
            });
        }

        if has_choices {
            let selected = question.cursor_option();
            let mut choice_rects = Vec::with_capacity(question.options.len());
            measure.choices = show_card_choices(ui, card, |ui, edge_gap| {
                ui.spacing_mut().item_spacing.y = 8.0;
                for (index, option) in question.options.iter().enumerate() {
                    let marked = ChoiceMark::is_at(card.mark, index);
                    let (clicked, choice) = show_question_option(
                        ui,
                        index,
                        &option.label,
                        option.description.as_deref(),
                        OptionLook {
                            selected: option.selected,
                            multi_select: question.multi_select,
                            enabled,
                            marked: marked || (question.multi_select && selected == Some(index)),
                        },
                    );
                    let rect = choice.outer;
                    if clicked {
                        actions.push(ComposerAction::AnswerQuestion { option: index });
                    }
                    if marked {
                        ChoiceMark::scroll_into_view(card.mark, ui, card, rect, edge_gap);
                    }
                    if selected == Some(index) {
                        keep_selected_choice_in_view(ui, card, selected, rect, &choice_rects);
                    }
                    choice_rects.push(choice);
                }
            });
            measure.choice_least = least_choice_height(&choice_rects, selected);
            measure.selected = selected;
            measure.choice_rects = choice_rects;
        }

        if !has_choices || question.has_hidden_options() {
            if show_question_action_button(ui, "Open terminal view", false, true).clicked() {
                actions.push(ComposerAction::SwitchToTerminal);
            }
        } else if question.multi_select {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let form = QuestionCardForm::from_question(question);
                let submit_refusal = kind.and_then(|kind| question_submit_refusal(kind, form));
                if show_answer_button(ui, "Submit", true, enabled, submit_refusal) {
                    actions.push(ComposerAction::SubmitQuestion);
                }
                let skip_refusal = kind.and_then(|kind| question_skip_refusal(kind, form));
                if show_answer_button(ui, "Skip", false, enabled, skip_refusal) {
                    actions.push(ComposerAction::SkipQuestion);
                }
            });
        }

        show_card_note(ui, &mut measure, card_notice, 11.5);
    });
    measure.height = card.response.rect.height();
    measure
}

const TAB_TEXT_SIZE: f32 = 11.5;

fn static_tabs(ui: &Ui, question: &Question) -> RichText {
    let tab_line = question
        .tabs
        .iter()
        .map(QuestionTab::label)
        .collect::<Vec<_>>()
        .join("  ·  ");
    RichText::new(tab_line)
        .size(card_size(ui, TAB_TEXT_SIZE))
        .color(theme::FG_DIM())
}

fn show_question_tabs(ui: &mut Ui, question: &Question, enabled: bool, actions: &mut Vec<ComposerAction>) {
    let Some(active) = question.active_tab else {
        ui.label(static_tabs(ui, question));
        return;
    };

    let can_switch = enabled && question.tabs.len() > 1;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
        for (idx, tab) in question.tabs.iter().enumerate() {
            let is_active = active == idx;
            let clickable = can_switch && !is_active;
            if show_question_tab_chip(ui, &tab.label(), is_active, clickable) {
                actions.push(ComposerAction::SwitchQuestionTab { tab: idx });
            }
        }
        if !question.review.is_empty() || active == question.tabs.len() {
            let is_active = active == question.tabs.len();
            let _ = show_question_tab_chip(ui, "Submit", is_active, false);
        }
    });
}

fn show_question_tab_chip(ui: &mut Ui, label: &str, active: bool, clickable: bool) -> bool {
    let (fg, weight) = if active {
        (theme::FG(), Weight::Semibold)
    } else if clickable {
        (theme::FG_SOFT(), Weight::Regular)
    } else {
        (theme::FG_DIM(), Weight::Regular)
    };
    let job = egui::text::LayoutJob::single_section(
        label.to_owned(),
        typeface_format(&FontId::proportional(card_size(ui, TAB_TEXT_SIZE)), fg, weight),
    );
    let galley = ui.painter().layout_job(job);
    let width = galley.size().x + card_size(ui, 14.0);
    let height = card_size(ui, 22.0);
    let sense = if clickable { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), sense);
    let response = if clickable {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    };
    if ui.is_rect_visible(rect) {
        let (fill, border) = if active {
            (
                theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.18),
                theme::ACCENT(),
            )
        } else if clickable && response.hovered() {
            (
                theme::blend(theme::PANEL_BG_ALT(), theme::FG(), 0.06),
                theme::BORDER_STRONG(),
            )
        } else {
            (theme::PANEL_BG_ALT(), theme::BORDER_SUBTLE())
        };
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(6),
            fill,
            Stroke::new(1.0, border),
            StrokeKind::Inside,
        );
        painter.galley(
            pos2(
                rect.center().x - galley.size().x * 0.5,
                rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            fg,
        );
    }
    clickable && response.clicked()
}

/// A button that is off because of `refusal` tells the reason on hover.
/// Returns whether one click answered the card.
fn show_answer_button(ui: &mut Ui, label: &str, primary: bool, enabled: bool, refusal: Option<ComposerError>) -> bool {
    let response = show_question_action_button(ui, label, primary, enabled && refusal.is_none());
    let clicked = answers_choice(&response);
    if let Some(reason) = refusal {
        response.on_hover_ui(|ui| {
            ui.label(reason.to_string());
        });
    }
    clicked
}

fn show_question_action_button(ui: &mut Ui, label: &str, primary: bool, enabled: bool) -> egui::Response {
    let fg = if !enabled {
        theme::FG_DIM()
    } else if primary {
        theme::BG()
    } else {
        theme::FG()
    };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), FontId::proportional(card_size(ui, 12.5)), fg);
    let width = galley.size().x + card_size(ui, 24.0);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(vec2(width, card_size(ui, CTRL_SIZE)), sense);
    if ui.is_rect_visible(rect) {
        let (fill, border) = if primary && enabled {
            let base = if response.hovered() {
                theme::blend(theme::ACCENT(), theme::FG(), 0.12)
            } else {
                theme::ACCENT()
            };
            (base, base)
        } else {
            let base = if enabled && response.hovered() {
                theme::blend(theme::PANEL_BG_ALT(), theme::FG(), 0.06)
            } else {
                theme::PANEL_BG_ALT()
            };
            (base, theme::BORDER_STRONG())
        };
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(10),
            fill,
            Stroke::new(1.0, border),
            StrokeKind::Inside,
        );
        painter.galley(
            pos2(
                rect.center().x - galley.size().x * 0.5,
                rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            fg,
        );
    }
    response
}
