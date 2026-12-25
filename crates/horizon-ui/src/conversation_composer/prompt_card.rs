//! Permission and approval prompt card painted above the conversation composer.
//!
//! Displays untrusted terminal command or diff text through the shared mono
//! text painter (`crate::mono_text`) with control/bidi characters
//! rendered as visible escapes and never elides the middle of a command.

use std::sync::Arc;

use egui::scroll_area::{ScrollBarVisibility, ScrollSource};
use egui::text::{LayoutJob, TextFormat};
use egui::{
    Color32, CornerRadius, FontId, Galley, Key, Margin, Modifiers, PointerButton, Pos2, Rect, RichText, ScrollArea,
    Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2,
};
use horizon_conversation::{
    ComposerAction, PermissionPrompt, PermissionPromptCode, PermissionPromptField, PermissionPromptForm,
    PermissionPromptKind, escape_untrusted_display_text,
};
use horizon_core::{CardNoticeTone, plan_permission_option_bytes};

use super::card_space::{
    CardFrame, CardMeasure, ChoiceRect, keep_selected_choice_in_view, least_choice_height, show_card_body,
    show_card_choices, show_card_note,
};
use super::card_text::{card_scale, card_size, title_galley};
use super::choice_confirm::{ChoiceMark, answers_choice};
use super::prompt_plan::show_prompt_plan_box;
use crate::mono_text::paint_mono_galley;
use crate::overflow_cue::paint_horizontal_overflow_cue;
use crate::theme;
use crate::typeface::{self, Weight};

const PROMPT_RADIUS: u8 = 10;
const CMD_BOX_RADIUS: u8 = 8;
const BTN_HEIGHT: f32 = 28.0;
const BTN_RADIUS: u8 = 10;
const PROMPT_BUTTON_MIN_WIDTH: f32 = 64.0;
const PROMPT_BUTTON_PAD_LEFT: f32 = 14.0;
const PROMPT_BUTTON_PAD_RIGHT: f32 = 10.0;
const PROMPT_BUTTON_PAD_Y: f32 = 6.0;
const PROMPT_LABEL_MIN_WIDTH: f32 = 24.0;
const PROMPT_KEY_CHIP_PAD_X: f32 = 10.0;
const PROMPT_KEY_CHIP_HEIGHT: f32 = 16.0;
/// The space between a label and its key chip.
const PROMPT_KEY_GAP: f32 = 8.0;
const MAX_CODE_BOX_HEIGHT: f32 = 180.0;
const CODE_SIZE: f32 = 12.5;
const HEADER_SIZE: f32 = 12.5;

/// Render the permission or approval prompt card above the composer. The
/// title, the buttons and the note keep their height. The body and the
/// choices scroll inside the heights of `card`.
pub(super) fn show_permission_card(
    ui: &mut Ui,
    card: CardFrame<'_>,
    prompt: &PermissionPrompt,
    enabled: bool,
    option_keys_disabled: bool,
    card_notice: Option<(&str, CardNoticeTone)>,
    actions: &mut Vec<ComposerAction>,
) -> CardMeasure {
    let mut measure = CardMeasure::default();
    let is_overlay = prompt.kind == PermissionPromptKind::AgentOverlay;
    let yellow = theme::PALETTE_YELLOW();
    let frame = if is_overlay {
        egui::Frame::new()
            .fill(theme::BG_ELEVATED())
            .stroke(Stroke::new(1.0, theme::BORDER_STRONG()))
            .corner_radius(CornerRadius::same(PROMPT_RADIUS))
            .inner_margin(Margin::symmetric(12, 10))
    } else {
        egui::Frame::new()
            .fill(theme::blend(theme::BG_ELEVATED(), yellow, 0.08))
            .stroke(Stroke::new(1.0, theme::alpha(yellow, 153)))
            .corner_radius(CornerRadius::same(PROMPT_RADIUS))
            .inner_margin(Margin::symmetric(12, 10))
    };

    let form = PermissionPromptForm::from_prompt(prompt);
    let has_choices = !is_overlay && form != PermissionPromptForm::Unknown && !prompt.options.is_empty();
    let has_body = prompt_has_body(prompt);
    let gaps = 1 + u8::from(has_body) + u8::from(card_notice.is_some());
    let layout = measure.fit_choice_frame(ui, frame, card, has_choices, gaps, None);
    let card = layout.frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = layout.gap;

        show_prompt_header(ui, prompt, yellow, card.title_rows);

        if is_overlay {
            show_card_note(ui, &mut measure, card_notice, 12.0);
            let row_width = prompt_button_row_width(ui);
            if show_prompt_button(ui, "Open terminal view", None, false, true, row_width) {
                actions.push(ComposerAction::SwitchToTerminal);
            }
            return;
        }

        if has_body {
            measure.body = show_card_body(ui, card, |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                show_prompt_body(ui, card.id_salt, prompt, actions);
            });
        }

        if form == PermissionPromptForm::Unknown {
            show_card_note(ui, &mut measure, card_notice, 12.0);
            let row_width = prompt_button_row_width(ui);
            if show_prompt_button(ui, "Open terminal view", None, true, true, row_width) {
                actions.push(ComposerAction::SwitchToTerminal);
            }
            return;
        }

        let selected = prompt
            .options
            .iter()
            .position(|opt| opt.is_default)
            .or(prompt.default_option);
        let mut choice_rects = Vec::with_capacity(prompt.options.len());
        measure.choices = show_card_choices(ui, card, |ui, edge_gap| {
            let row_width = prompt_button_row_width(ui);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                for (index, opt) in prompt.options.iter().enumerate() {
                    let label = escape_untrusted_display_text(&opt.label);
                    let key = (!option_keys_disabled && !opt.key.is_empty()).then_some(opt.key.as_str());
                    let is_default = opt.is_default || prompt.default_option == Some(index);
                    let option_enabled = enabled && plan_permission_option_bytes(form, Some(prompt), index).is_some();
                    let marked = ChoiceMark::is_at(card.mark, index);
                    let (clicked, choice) =
                        show_prompt_button_at(ui, &label, key, is_default, option_enabled, row_width, marked);
                    let rect = choice.outer;
                    if clicked {
                        actions.push(ComposerAction::AnswerPermission { option: index });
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
        });
        measure.choice_least = least_choice_height(&choice_rects, selected);
        measure.selected = selected;
        measure.choice_rects = choice_rects;

        show_card_note(ui, &mut measure, card_notice, 12.0);
    });
    measure.height = card.response.rect.height();
    measure
}

fn prompt_has_body(prompt: &PermissionPrompt) -> bool {
    let filled = |text: &Option<String>| text.as_deref().is_some_and(|text| !text.trim().is_empty());
    filled(&prompt.environment) || filled(&prompt.description) || !prompt.fields.is_empty() || prompt.code.is_some()
}

/// The card body: the environment, the command preview or the fields, and
/// the description.
fn show_prompt_body(ui: &mut Ui, id_salt: &str, prompt: &PermissionPrompt, actions: &mut Vec<ComposerAction>) {
    if let Some(environment) = prompt.environment.as_deref().filter(|e| !e.trim().is_empty()) {
        show_prompt_environment(ui, environment);
    }

    if prompt.fields.is_empty() {
        if let Some(code) = &prompt.code {
            if prompt.kind == PermissionPromptKind::Plan {
                show_prompt_plan_box(ui, id_salt, code, actions);
            } else {
                show_prompt_code_box(ui, id_salt, code, actions);
            }
        }

        if let Some(description) = prompt.description.as_deref().filter(|d| !d.trim().is_empty()) {
            // The text of a tool of a server is not the agent's own.
            let label = if prompt.is_claude_tool_use() {
                "Tool description: "
            } else {
                "Agent description: "
            };
            show_prompt_description(ui, label, description);
        }
    } else {
        if let Some(description) = prompt.description.as_deref().filter(|d| !d.trim().is_empty()) {
            ui.label(
                RichText::new(escape_untrusted_display_text(description))
                    .size(card_size(ui, 12.0))
                    .color(theme::FG_SOFT()),
            );
        }
        show_prompt_fields(ui, &prompt.fields);
    }
}

/// Match a pressed key against the active permission prompt's own option keys
/// and verify through the merged rule function (`plan_permission_option_bytes`)
/// that the option is activatable. Never matches Enter, Space, Tab, or arrows.
pub(super) fn permission_option_for_key(
    prompt: &PermissionPrompt,
    key: Key,
    modifiers: Modifiers,
) -> Option<(usize, char)> {
    if modifiers.ctrl || modifiers.alt || modifiers.command || modifiers.mac_cmd {
        return None;
    }
    let ch = key_to_option_char(key, modifiers.shift)?;
    let form = PermissionPromptForm::from_prompt(prompt);
    let mut buf = [0u8; 4];
    let needle: &str = ch.encode_utf8(&mut buf);
    let index = prompt.options.iter().position(|opt| opt.key == needle)?;
    plan_permission_option_bytes(form, Some(prompt), index)?;
    Some((index, ch))
}

const fn key_to_option_char(key: Key, shift: bool) -> Option<char> {
    if shift {
        return match key {
            Key::A => Some('A'),
            Key::B => Some('B'),
            Key::C => Some('C'),
            Key::D => Some('D'),
            Key::E => Some('E'),
            Key::F => Some('F'),
            Key::G => Some('G'),
            Key::H => Some('H'),
            Key::I => Some('I'),
            Key::J => Some('J'),
            Key::K => Some('K'),
            Key::L => Some('L'),
            Key::M => Some('M'),
            Key::N => Some('N'),
            Key::O => Some('O'),
            Key::P => Some('P'),
            Key::Q => Some('Q'),
            Key::R => Some('R'),
            Key::S => Some('S'),
            Key::T => Some('T'),
            Key::U => Some('U'),
            Key::V => Some('V'),
            Key::W => Some('W'),
            Key::X => Some('X'),
            Key::Y => Some('Y'),
            Key::Z => Some('Z'),
            _ => None,
        };
    }
    match key {
        Key::Num0 => Some('0'),
        Key::Num1 => Some('1'),
        Key::Num2 => Some('2'),
        Key::Num3 => Some('3'),
        Key::Num4 => Some('4'),
        Key::Num5 => Some('5'),
        Key::Num6 => Some('6'),
        Key::Num7 => Some('7'),
        Key::Num8 => Some('8'),
        Key::Num9 => Some('9'),
        Key::A => Some('a'),
        Key::B => Some('b'),
        Key::C => Some('c'),
        Key::D => Some('d'),
        Key::E => Some('e'),
        Key::F => Some('f'),
        Key::G => Some('g'),
        Key::H => Some('h'),
        Key::I => Some('i'),
        Key::J => Some('j'),
        Key::K => Some('k'),
        Key::L => Some('l'),
        Key::M => Some('m'),
        Key::N => Some('n'),
        Key::O => Some('o'),
        Key::P => Some('p'),
        Key::Q => Some('q'),
        Key::R => Some('r'),
        Key::S => Some('s'),
        Key::T => Some('t'),
        Key::U => Some('u'),
        Key::V => Some('v'),
        Key::W => Some('w'),
        Key::X => Some('x'),
        Key::Y => Some('y'),
        Key::Z => Some('z'),
        _ => None,
    }
}

fn show_prompt_header(ui: &mut Ui, prompt: &PermissionPrompt, yellow: Color32, most_title_rows: usize) {
    let is_overlay = prompt.kind == PermissionPromptKind::AgentOverlay;
    let badge = match prompt.kind {
        PermissionPromptKind::Command => "Permission",
        PermissionPromptKind::Edit => "Edit approval",
        PermissionPromptKind::Plan => "Plan approval",
        PermissionPromptKind::TrustFolder => "Trust folder",
        PermissionPromptKind::Tool => "Confirmation",
        PermissionPromptKind::AgentOverlay => "Agent menu",
        PermissionPromptKind::Unknown if prompt.is_terminal_question() => PermissionPrompt::TERMINAL_QUESTION_TITLE,
        PermissionPromptKind::Unknown => "Unrecognized prompt",
    };

    // The mark and the badge stay on the first line of a title that wraps.
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
        if !is_overlay {
            let line = FontId::proportional(card_size(ui, HEADER_SIZE));
            let line_height = ui.fonts_mut(|fonts| fonts.row_height(&line));
            let (mark_rect, _) = ui.allocate_exact_size(vec2(card_size(ui, 12.0), line_height), Sense::hover());
            if ui.is_rect_visible(mark_rect) {
                paint_needs_mark(ui.painter(), mark_rect.center(), card_scale(ui), yellow);
            }
        }

        let badge_color = if is_overlay { theme::FG() } else { yellow };
        let badge_job = LayoutJob::single_section(
            badge.to_owned(),
            typeface::format(
                &FontId::proportional(card_size(ui, HEADER_SIZE)),
                badge_color,
                Weight::Semibold,
            ),
        );
        ui.add(egui::Label::new(badge_job).truncate());

        let title = escape_untrusted_display_text(&prompt.title);
        let subtitle = match prompt.target.as_deref().filter(|t| !t.is_empty()) {
            Some(target) => {
                let safe_target = escape_untrusted_display_text(target);
                if title.contains(&safe_target) {
                    title
                } else {
                    format!("{safe_target} · {title}")
                }
            }
            None => title,
        };
        if !subtitle.is_empty() && !subtitle.eq_ignore_ascii_case(badge) {
            let title_job = LayoutJob::simple(
                subtitle,
                FontId::proportional(card_size(ui, HEADER_SIZE)),
                theme::FG_SOFT(),
                f32::INFINITY,
            );
            ui.label(title_galley(ui, title_job, most_title_rows));
        }
    });
}

fn show_prompt_fields(ui: &mut Ui, fields: &[PermissionPromptField]) {
    let box_frame = egui::Frame::new()
        .fill(theme::BG())
        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE()))
        .corner_radius(CornerRadius::same(CMD_BOX_RADIUS))
        .inner_margin(Margin::symmetric(10, 8));

    box_frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 5.0;
        for field in fields {
            let safe_label = escape_untrusted_display_text(&field.label);
            let safe_value = escape_untrusted_display_text(&field.value);
            let is_url = field.label.eq_ignore_ascii_case("url");
            let mut job = LayoutJob::default();
            job.append(
                &format!("{safe_label}: "),
                0.0,
                typeface::format(
                    &FontId::proportional(card_size(ui, 12.0)),
                    theme::FG_DIM(),
                    Weight::Semibold,
                ),
            );
            if is_url {
                let mut fmt = TextFormat::simple(FontId::monospace(card_size(ui, 12.0)), theme::ACCENT());
                fmt.line_height = Some(card_size(ui, 17.5));
                job.append(&safe_value, 0.0, fmt);
            } else {
                let mut fmt =
                    typeface::format(&FontId::proportional(card_size(ui, 12.5)), theme::FG(), Weight::Regular);
                fmt.line_height = Some(card_size(ui, 18.0));
                job.append(&safe_value, 0.0, fmt);
            }
            ui.label(job);
        }
    });
}

fn show_prompt_environment(ui: &mut Ui, environment: &str) {
    let safe_env = escape_untrusted_display_text(environment);
    let mut job = LayoutJob::default();
    job.append(
        "Environment: ",
        0.0,
        typeface::format(
            &FontId::proportional(card_size(ui, 11.5)),
            theme::FG_DIM(),
            Weight::Regular,
        ),
    );
    job.append(
        &safe_env,
        0.0,
        typeface::format(
            &FontId::proportional(card_size(ui, 11.5)),
            theme::FG_SOFT(),
            Weight::Medium,
        ),
    );
    ui.label(job);
}

fn show_prompt_description(ui: &mut Ui, label: &str, description: &str) {
    let safe_desc = escape_untrusted_display_text(description);
    let mut job = LayoutJob::default();
    job.append(
        label,
        0.0,
        typeface::format(
            &FontId::proportional(card_size(ui, 12.0)),
            theme::FG_DIM(),
            Weight::Semibold,
        ),
    );
    job.append(
        &safe_desc,
        0.0,
        typeface::format(
            &FontId::proportional(card_size(ui, 12.0)),
            theme::FG_SOFT(),
            Weight::Regular,
        ),
    );
    ui.label(job);
}

fn show_prompt_code_box(ui: &mut Ui, id_salt: &str, code: &PermissionPromptCode, actions: &mut Vec<ComposerAction>) {
    let safe_text = escape_untrusted_display_text(&code.text);
    let is_diff = code.language.as_deref() == Some("diff");
    let job = build_prompt_code_job(&safe_text, is_diff, card_scale(ui));
    let galley = ui.painter().layout_job(job);

    let box_frame = egui::Frame::new()
        .fill(theme::BG())
        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE()))
        .corner_radius(CornerRadius::same(CMD_BOX_RADIUS))
        .inner_margin(Margin::symmetric(10, 7));

    box_frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        let mut scroll = egui::style::ScrollStyle::solid();
        scroll.bar_width = 6.0;
        scroll.bar_inner_margin = 4.0;
        scroll.bar_outer_margin = 0.0;
        scroll.handle_min_length = 24.0;
        ui.style_mut().spacing.scroll = scroll;
        let scroll_out = ScrollArea::both()
            .id_salt((id_salt, "permission_prompt_code"))
            // The bar stays at the edge of the box, not at the end of the longest line.
            .auto_shrink([false, true])
            .max_height(card_size(ui, MAX_CODE_BOX_HEIGHT))
            .scroll_bar_visibility(ScrollBarVisibility::VisibleWhenNeeded)
            .scroll_source(ScrollSource::SCROLL_BAR | ScrollSource::MOUSE_WHEEL)
            .show(ui, |ui| {
                let (rect, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
                if ui.is_rect_visible(rect) {
                    let _ = paint_mono_galley(ui, rect.min, galley, theme::FG());
                }
            });
        // This box also scrolls down, so it can show less than the full text.
        let text_height = scroll_out.content_size.y.min(scroll_out.inner_rect.height());
        paint_horizontal_overflow_cue(ui, &scroll_out, text_height, theme::BG(), 1.0);
    });

    if code.truncated {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
            ui.label(
                RichText::new("Output truncated at limit. Inspect the full text in Terminal view.")
                    .size(card_size(ui, 11.5))
                    .color(theme::PALETTE_YELLOW()),
            );
            let row_width = prompt_button_row_width(ui);
            if show_prompt_button(ui, "Open terminal view", None, false, true, row_width) {
                actions.push(ComposerAction::SwitchToTerminal);
            }
        });
    }
}

fn build_prompt_code_job(text: &str, is_diff: bool, scale: f32) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    let font = FontId::monospace(CODE_SIZE * scale);
    let line_height = 18.75 * scale;

    if !is_diff {
        let mut fmt = TextFormat::simple(font, theme::FG());
        fmt.line_height = Some(line_height);
        job.append(text, 0.0, fmt);
        return job;
    }

    for (idx, line) in text.split('\n').enumerate() {
        if idx > 0 {
            let mut nl_fmt = TextFormat::simple(font.clone(), theme::FG());
            nl_fmt.line_height = Some(line_height);
            job.append("\n", 0.0, nl_fmt);
        }
        let trimmed = line.trim_start();
        let color = if trimmed.starts_with("@@") {
            theme::PALETTE_CYAN()
        } else if is_diff_addition(line) {
            theme::PALETTE_GREEN()
        } else if is_diff_removal(line) {
            theme::PALETTE_RED()
        } else {
            theme::FG()
        };
        let mut fmt = TextFormat::simple(font.clone(), color);
        fmt.line_height = Some(line_height);
        job.append(line, 0.0, fmt);
    }
    job
}

pub(super) fn is_diff_addition(line: &str) -> bool {
    is_diff_marker_line(line, '+', "+++")
}

pub(super) fn is_diff_removal(line: &str) -> bool {
    is_diff_marker_line(line, '-', "---")
}

fn is_diff_marker_line(line: &str, marker: char, triple: &str) -> bool {
    if line.starts_with(marker) && !line.starts_with(triple) {
        return true;
    }
    let trimmed = line.trim_start_matches(' ');
    let digits_len = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    if digits_len == 0 {
        return false;
    }
    // Claude Code numbered diff rows place the `+`/`-` marker one space after
    // the line number (`4 +- Station C`). Two or more spaces after the number
    // (`2  - Station A`) indicate an unchanged context line whose content starts
    // with `-` or `+`.
    let Some(after_sep) = trimmed[digits_len..].strip_prefix(' ') else {
        return false;
    };
    after_sep.starts_with(marker)
}

/// The widest row that a permission option can use: the content width of
/// the card. An option that is wider than the rest of the current row moves
/// to the next row, and its label wraps when it is wider than a full row.
pub(super) fn prompt_button_row_width(ui: &Ui) -> f32 {
    ui.available_width().max(PROMPT_BUTTON_MIN_WIDTH)
}

struct PromptButtonLayout {
    label: Arc<Galley>,
    key: Option<Arc<Galley>>,
    size: Vec2,
}

/// Lays out one option. The label is never cut: it wraps inside the option
/// and the option grows with it.
fn layout_prompt_button(
    ui: &Ui,
    label: &str,
    key_hint: Option<&str>,
    fg: Color32,
    weight: Weight,
    row_width: f32,
) -> PromptButtonLayout {
    let key = key_hint.map(|k| {
        ui.painter()
            .layout_no_wrap(k.to_owned(), FontId::monospace(card_size(ui, 10.0)), fg)
    });
    let key_column = key.as_ref().map_or(0.0, |g| {
        g.size().x + card_size(ui, PROMPT_KEY_CHIP_PAD_X) + PROMPT_KEY_GAP
    });
    let chrome = PROMPT_BUTTON_PAD_LEFT + PROMPT_BUTTON_PAD_RIGHT + key_column;
    let mut job = LayoutJob::single_section(
        label.to_owned(),
        typeface::format(&FontId::proportional(card_size(ui, 12.5)), fg, weight),
    );
    job.wrap.max_width = (row_width - chrome).max(PROMPT_LABEL_MIN_WIDTH);
    let label = ui.painter().layout_job(job);
    let size = vec2(
        (label.size().x + chrome).min(row_width.max(PROMPT_BUTTON_MIN_WIDTH)),
        (label.size().y + 2.0 * PROMPT_BUTTON_PAD_Y).max(card_size(ui, BTN_HEIGHT)),
    );
    PromptButtonLayout { label, key, size }
}

pub(super) fn show_prompt_button(
    ui: &mut Ui,
    label: &str,
    key_hint: Option<&str>,
    primary: bool,
    enabled: bool,
    row_width: f32,
) -> bool {
    show_prompt_button_at(ui, label, key_hint, primary, enabled, row_width, false).0
}

/// Move to a new row when `width` does not fit in the rest of this one. A row
/// that egui wraps by itself keeps the height of the row above, so a short
/// option below a wrapped option would float in empty space.
fn start_own_row_when_full(ui: &mut Ui, width: f32) {
    let row_has_items = ui.cursor().left() > ui.max_rect().left();
    if row_has_items && ui.available_size_before_wrap().x < width {
        ui.end_row();
    }
}

/// Show one option and return its click and its rectangle. `marked` is true
/// for the choice that waits for the second press of its key.
fn show_prompt_button_at(
    ui: &mut Ui,
    label: &str,
    key_hint: Option<&str>,
    primary: bool,
    enabled: bool,
    row_width: f32,
    marked: bool,
) -> (bool, ChoiceRect) {
    let fg = if !enabled {
        theme::FG_DIM()
    } else if primary {
        theme::BG()
    } else {
        theme::FG()
    };
    let weight = if primary { Weight::Semibold } else { Weight::Regular };
    let layout = layout_prompt_button(ui, label, key_hint, fg, weight, row_width);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    start_own_row_when_full(ui, layout.size.x);
    let (rect, response) = ui.allocate_exact_size(layout.size, sense);
    let label_top = rect.center().y - layout.label.size().y * 0.5;
    let origin = pos2(rect.left() + PROMPT_BUTTON_PAD_LEFT, label_top);
    let choice = ChoiceRect::measured(rect, origin, &layout.label);

    if ui.is_rect_visible(rect) {
        // A marked choice has the look of a choice under the pointer.
        let lifted = response.hovered() || marked;
        let (fill, border) = if primary && enabled {
            let base = if lifted {
                theme::blend(theme::PALETTE_YELLOW(), theme::FG(), 0.12)
            } else {
                theme::PALETTE_YELLOW()
            };
            (base, base)
        } else {
            let base = if enabled && lifted {
                theme::blend(theme::PANEL_BG_ALT(), theme::FG(), 0.06)
            } else {
                theme::PANEL_BG_ALT()
            };
            (base, theme::BORDER_STRONG())
        };
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(BTN_RADIUS),
            fill,
            Stroke::new(1.0, border),
            StrokeKind::Inside,
        );

        let first_row_height = layout
            .label
            .rows
            .first()
            .map_or(layout.label.size().y, |row| row.height());
        painter.galley(origin, layout.label, fg);

        if let Some(kg) = layout.key {
            // The key chip stays level with the first label line.
            let chip_size = vec2(
                kg.size().x + card_size(ui, PROMPT_KEY_CHIP_PAD_X),
                card_size(ui, PROMPT_KEY_CHIP_HEIGHT),
            );
            let chip_rect = Rect::from_center_size(
                pos2(
                    rect.right() - PROMPT_BUTTON_PAD_RIGHT - chip_size.x * 0.5,
                    label_top + first_row_height * 0.5,
                ),
                chip_size,
            );
            let chip_border = if primary && enabled {
                theme::alpha(fg, 180)
            } else {
                theme::BORDER_SUBTLE()
            };
            painter.rect(
                chip_rect,
                CornerRadius::same(4),
                Color32::TRANSPARENT,
                Stroke::new(1.0, chip_border),
                StrokeKind::Inside,
            );
            painter.galley(chip_rect.center() - kg.size() * 0.5, kg, fg);
        }
    }

    // Primary pointer clicks only: keyboard Enter or Space on a focused card
    // button must never activate a permission option.
    let answered = enabled && response.clicked_by(PointerButton::Primary) && answers_choice(&response);
    (answered, choice)
}

fn paint_needs_mark(painter: &egui::Painter, center: Pos2, scale: f32, yellow: Color32) {
    painter.circle_filled(center, 5.6 * scale, yellow);
    let fg = theme::PANEL_BG();
    painter.line_segment(
        [
            pos2(center.x, center.y - 3.0 * scale),
            pos2(center.x, center.y + 0.7 * scale),
        ],
        Stroke::new(1.6 * scale, fg),
    );
    painter.circle_filled(pos2(center.x, center.y + 2.8 * scale), 0.9 * scale, fg);
}
