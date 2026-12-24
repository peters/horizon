//! Slash command autocomplete popup painted above the conversation composer.
//!
//! Uses only the static per-agent command table from `horizon-conversation`
//! (`filter_slash_commands`), caches the filtered list across frames so idle
//! frames do zero list rebuilding, performs no I/O, and requests no idle
//! repaints.

use egui::{
    Align, CornerRadius, Event, FontId, Id, Key, Layout, Margin, Rect, Sense, Stroke, Ui, UiBuilder, Vec2, pos2, vec2,
};
use horizon_conversation::{AgentKind, ComposerDraft, SlashCommand, filter_slash_commands};

use crate::mono_text::paint_mono_galley;
use crate::theme;
use crate::typeface::{self, Weight};

use super::input::{consume_key_event, set_cursor_to_end};

/// True while the slash command popup must stay closed.
pub(super) fn slash_popup_blocked(
    state: &super::ComposerWidgetState,
    props: &super::ComposerProps<'_>,
    panel_state: horizon_core::PanelAgentState,
) -> bool {
    !props.slash_popup_allowed
        || !panel_state.allows_slash_popup()
        || props.model_change_pending
        || state.model_picker.is_open()
}

const POPUP_RADIUS: u8 = 12;
pub(super) const ROW_HEIGHT: f32 = 34.0;
const CMD_COL_WIDTH: f32 = 118.0;

/// Persistent UI state for the slash command popup.
#[derive(Clone, Debug, Default)]
pub(super) struct SlashPopupState {
    pub(super) selected_index: usize,
    /// The next frame scrolls the list to the selected row.
    reveal_selected: bool,
    pub(super) dismissed_text: Option<String>,
    cached_kind: Option<AgentKind>,
    cached_draft: String,
    cached_blocked: bool,
    cached_dismissed: bool,
    cache_valid: bool,
    cached_commands: Vec<SlashCommand>,
    #[cfg(test)]
    pub(super) rebuild_count: usize,
}

impl SlashPopupState {
    pub(super) const fn new() -> Self {
        Self {
            selected_index: 0,
            reveal_selected: false,
            dismissed_text: None,
            cached_kind: None,
            cached_draft: String::new(),
            cached_blocked: false,
            cached_dismissed: false,
            cache_valid: false,
            cached_commands: Vec::new(),
            #[cfg(test)]
            rebuild_count: 0,
        }
    }

    /// Reset dismissal so the popup can open for the current draft (for example
    /// when the user clicks the `/` button).
    pub(super) fn reopen(&mut self) {
        self.dismissed_text = None;
        self.selected_index = 0;
        self.cache_valid = false;
    }

    /// Refresh the cached filtered command slice only when `(agent_kind,
    /// draft_text, blocked, dismissed)` changed since the last frame.
    pub(super) fn sync_commands(&mut self, agent_kind: Option<AgentKind>, draft_text: &str, blocked: bool) {
        if self.dismissed_text.as_deref().is_some_and(|d| d != draft_text) {
            self.dismissed_text = None;
        }
        let dismissed = self.dismissed_text.as_deref() == Some(draft_text);
        if self.cache_valid
            && self.cached_kind == agent_kind
            && self.cached_blocked == blocked
            && self.cached_dismissed == dismissed
            && self.cached_draft == draft_text
        {
            return;
        }

        self.cached_kind = agent_kind;
        self.cached_blocked = blocked;
        self.cached_dismissed = dismissed;
        self.cached_draft.clear();
        self.cached_draft.push_str(draft_text);
        self.cache_valid = true;
        self.reveal_selected = true;
        #[cfg(test)]
        {
            self.rebuild_count += 1;
        }

        self.cached_commands.clear();
        if blocked || dismissed {
            self.selected_index = 0;
            return;
        }
        let Some(kind) = agent_kind else {
            self.selected_index = 0;
            return;
        };
        self.cached_commands = filter_slash_commands(kind, draft_text);
        if self.cached_commands.is_empty() {
            self.selected_index = 0;
        } else if self.selected_index >= self.cached_commands.len() {
            self.selected_index = self.cached_commands.len() - 1;
        }
    }

    /// Return the currently cached filtered commands for this frame.
    pub(super) fn commands(&self) -> &[SlashCommand] {
        &self.cached_commands
    }

    /// Apply a chosen command to `draft`, moving the cursor to the end and
    /// closing the popup so the next Enter sends the command by the normal rule.
    pub(super) fn accept_command(
        &mut self,
        ctx: &egui::Context,
        text_edit_id: Id,
        draft: &mut ComposerDraft,
        cmd: SlashCommand,
    ) {
        if draft.set_text(cmd.name).is_ok() {
            set_cursor_to_end(ctx, text_edit_id, &draft.text);
            self.dismissed_text = Some(draft.text.clone());
            self.selected_index = 0;
            self.cache_valid = false;
        }
    }

    fn dismiss(&mut self, draft_text: &str) {
        self.dismissed_text = Some(draft_text.to_owned());
        self.selected_index = 0;
        self.cache_valid = false;
    }
}

/// Handle Up/Down/Enter/Tab/Escape while the slash command popup is visible.
///
/// Consumes handled key events so they do not also trigger prompt submit,
/// history navigation, or key forwarding.
pub(super) fn handle_slash_popup_keys(
    ctx: &egui::Context,
    text_edit_id: Id,
    draft: &mut ComposerDraft,
    slash: &mut SlashPopupState,
) -> bool {
    let command_count = slash.commands().len();
    if command_count == 0 {
        return false;
    }
    let keys: Vec<Key> = ctx.input(|input| {
        input
            .events
            .iter()
            .filter_map(|event| match event {
                Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } if !modifiers.ctrl && !modifiers.alt && !modifiers.command && !modifiers.shift => Some(*key),
                _ => None,
            })
            .collect()
    });

    let mut handled = false;
    for key in keys {
        match key {
            Key::ArrowUp => {
                consume_key_event(ctx, key);
                slash.selected_index = if slash.selected_index == 0 {
                    command_count - 1
                } else {
                    slash.selected_index - 1
                };
                slash.reveal_selected = true;
                handled = true;
            }
            Key::ArrowDown => {
                consume_key_event(ctx, key);
                slash.selected_index = (slash.selected_index + 1) % command_count;
                slash.reveal_selected = true;
                handled = true;
            }
            Key::Enter | Key::Tab => {
                consume_key_event(ctx, key);
                if let Some(&cmd) = slash.commands().get(slash.selected_index) {
                    slash.accept_command(ctx, text_edit_id, draft, cmd);
                }
                handled = true;
                break;
            }
            Key::Escape => {
                consume_key_event(ctx, key);
                slash.dismiss(&draft.text);
                handled = true;
                break;
            }
            _ => {}
        }
    }
    handled
}

/// Float the slash command list directly above `composer_rect` (or below when
/// there is no room above in standalone top-aligned layouts) without moving the
/// composer frame, returning any clicked command.
pub(super) fn show_floating_slash_popup(
    ui: &mut Ui,
    id_salt: Id,
    composer_rect: Rect,
    slash: &mut SlashPopupState,
    enabled: bool,
) -> Option<SlashCommand> {
    let commands = slash.commands();
    if commands.is_empty() {
        return None;
    }
    let popup_gap = 6.0;
    let count_f32 = f32::from(u16::try_from(commands.len()).unwrap_or(u16::MAX));
    let full_h = count_f32 * ROW_HEIGHT + 2.0;
    let clip_top = ui.clip_rect().min.y + 4.0;
    let available_above = (composer_rect.min.y - popup_gap - clip_top).max(0.0);
    let (popup_rect, max_h) = if available_above >= ROW_HEIGHT {
        let h = full_h.min(available_above);
        (
            Rect::from_min_max(
                pos2(composer_rect.min.x, composer_rect.min.y - popup_gap - h),
                pos2(composer_rect.max.x, composer_rect.min.y - popup_gap),
            ),
            h,
        )
    } else {
        let h = full_h.min((ui.clip_rect().max.y - composer_rect.max.y - popup_gap).max(ROW_HEIGHT));
        (
            Rect::from_min_max(
                pos2(composer_rect.min.x, composer_rect.max.y + popup_gap),
                pos2(composer_rect.max.x, composer_rect.max.y + popup_gap + h),
            ),
            h,
        )
    };
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(popup_rect)
            .layout(Layout::top_down(Align::Min)),
        |ui| show_slash_popup(ui, id_salt, slash, max_h, enabled),
    )
    .inner
}

/// Paint the slash command list inside the current rect and return any clicked command.
fn show_slash_popup(
    ui: &mut Ui,
    id_salt: Id,
    slash: &mut SlashPopupState,
    max_height: f32,
    enabled: bool,
) -> Option<SlashCommand> {
    let commands = &slash.cached_commands;
    let selected_index = &mut slash.selected_index;
    let reveal_selected = std::mem::take(&mut slash.reveal_selected);
    // A list that opens or scrolls under a resting pointer keeps the row of the keyboard.
    let pointer_moved = ui.input(|input| input.pointer.delta() != Vec2::ZERO);
    let mut chosen = None;
    let frame = egui::Frame::new()
        .fill(theme::PANEL_BG())
        .stroke(Stroke::new(1.0, theme::BORDER_STRONG()))
        .corner_radius(CornerRadius::same(POPUP_RADIUS))
        .inner_margin(Margin::ZERO);

    let full_height = f32::from(u16::try_from(commands.len()).unwrap_or(u16::MAX)) * ROW_HEIGHT;
    let needs_scroll = full_height > max_height + 0.5;

    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

        let mut paint_rows = |ui: &mut Ui| {
            for (idx, &cmd) in commands.iter().enumerate() {
                let is_selected = idx == *selected_index;
                let (rect, response) = ui.allocate_exact_size(
                    vec2(ui.available_width(), ROW_HEIGHT),
                    if enabled { Sense::click() } else { Sense::hover() },
                );
                if enabled && pointer_moved && response.hovered() {
                    *selected_index = idx;
                }
                if needs_scroll && reveal_selected && is_selected {
                    ui.scroll_to_rect(rect, None);
                }
                if ui.is_rect_visible(rect) {
                    let fill = if is_selected {
                        theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.28)
                    } else {
                        theme::PANEL_BG()
                    };
                    let radius = CornerRadius {
                        nw: if idx == 0 { POPUP_RADIUS } else { 0 },
                        ne: if idx == 0 { POPUP_RADIUS } else { 0 },
                        sw: if idx + 1 == commands.len() { POPUP_RADIUS } else { 0 },
                        se: if idx + 1 == commands.len() { POPUP_RADIUS } else { 0 },
                    };
                    ui.painter().rect_filled(rect, radius, fill);

                    let cmd_col_w = CMD_COL_WIDTH.min((rect.width() * 0.48).max(64.0));
                    let cmd_job = egui::text::LayoutJob::single_section(
                        cmd.name.to_owned(),
                        typeface::format(&FontId::monospace(12.0), theme::FG(), Weight::Semibold),
                    );
                    let cmd_galley = ui.painter().layout_job(cmd_job);
                    let cmd_pos = pos2(rect.left() + 12.0, rect.center().y - cmd_galley.size().y * 0.5);
                    let _ = paint_mono_galley(ui, cmd_pos, cmd_galley, theme::FG());

                    let desc_color = if is_selected { theme::FG() } else { theme::FG_SOFT() };
                    let desc_galley =
                        ui.painter()
                            .layout_no_wrap(cmd.description.to_owned(), FontId::proportional(12.5), desc_color);
                    let desc_x = rect.left() + 12.0 + cmd_col_w + 12.0;
                    if desc_x < rect.right() - 8.0 {
                        let clip =
                            Rect::from_min_max(pos2(desc_x, rect.top()), pos2(rect.right() - 10.0, rect.bottom()));
                        ui.painter().with_clip_rect(ui.clip_rect().intersect(clip)).galley(
                            pos2(desc_x, rect.center().y - desc_galley.size().y * 0.5),
                            desc_galley,
                            desc_color,
                        );
                    }
                }
                if enabled && response.clicked() {
                    chosen = Some(cmd);
                }
            }
        };

        if needs_scroll {
            egui::ScrollArea::vertical()
                .id_salt((id_salt, "slash_popup_scroll"))
                .max_height(max_height.max(ROW_HEIGHT))
                .animated(false)
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    paint_rows(ui);
                });
        } else {
            paint_rows(ui);
        }
    });
    chosen
}
