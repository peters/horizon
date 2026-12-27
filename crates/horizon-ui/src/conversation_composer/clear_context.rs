//! **Clear context** (CONV-335): the card that asks before the agent forgets the conversation.
//!
//! The card opens above the composer, with its right edge on the right edge of the composer. It has the keyboard
//! while it is open. The focus starts on Cancel, so Enter alone never clears the context. The card closes by itself
//! when the reason to allow the clear ends. The host checks again before it writes something.

use std::time::Instant;

use egui::{Align2, Area, CornerRadius, Event, EventFilter, Frame, Id, Key, Margin, Order, Rect, RichText, Stroke, Ui};
use horizon_conversation::{AgentKind, ComposerAction, clear_command_for_agent, clear_context_effect};
use horizon_core::{ClearContextRefusal, ModelSwitchRefusal, clear_context_state_refusal};

use super::input::{consume_key_event, panel_agent_state, return_focus_to_composer};
use super::popup_place::{POPUP_ANCHOR_GAP, POPUP_WINDOW_MARGIN};
use super::tray_popup::primary_press_pos;
use super::{ComposerProps, ComposerWidgetState};
use crate::dialog_buttons::{chrome_button, primary_button};
use crate::theme;

pub(super) const CLEAR_CONTEXT: &str = "Clear context";
const TITLE: &str = "Clear context?";
const CANCEL: &str = "Cancel";

/// What the last look at the terminal says to **Clear context**. The host looks again before it writes.
#[derive(Clone, Copy, Debug)]
pub struct ClearFacts {
    /// Horizon knows that the agent runs without its hooks.
    pub runs_no_hooks: bool,
    /// The input line of the terminal has a text.
    pub terminal_has_text: bool,
}

impl ClearFacts {
    /// Nothing is known that stops the clear or that changes its text.
    pub const NONE: Self = Self {
        runs_no_hooks: false,
        terminal_has_text: false,
    };
}

/// The button of the card that has the keyboard.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Target {
    #[default]
    Cancel,
    Clear,
}

#[derive(Clone, Debug)]
pub(super) struct ClearContextState {
    open: bool,
    /// The command of an earlier click is still on its way.
    running: bool,
    /// When this device learned that the last command and its Enter went out.
    sent_at: Option<Instant>,
    target: Target,
    /// The card had the keyboard at the end of the last frame.
    holds_focus: bool,
    /// Tab moved the focus of egui in this frame, so another widget can have it for one frame.
    tab_pressed: bool,
    /// Enter pressed a button of the card and is still down. Its repeats must not send the draft.
    enter_down: bool,
    /// The button in the action row, in the coordinates of the panel.
    button_rect: Option<Rect>,
    #[cfg(test)]
    pub(super) screen: CardScreen,
}

/// Window coordinates for the UI tests.
#[cfg(test)]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct CardScreen {
    pub(crate) button: Option<Rect>,
    pub(crate) card: Option<Rect>,
    pub(crate) composer: Option<Rect>,
    pub(crate) cancel: Option<Rect>,
    pub(crate) clear: Option<Rect>,
}

impl ClearContextState {
    pub(super) const fn new() -> Self {
        Self {
            open: false,
            running: false,
            sent_at: None,
            target: Target::Cancel,
            holds_focus: false,
            tab_pressed: false,
            enter_down: false,
            button_rect: None,
            #[cfg(test)]
            screen: CardScreen {
                button: None,
                card: None,
                composer: None,
                cancel: None,
                clear: None,
            },
        }
    }
}

impl ComposerWidgetState {
    /// Whether a popup of the composer that takes the keyboard is open: the model picker or the card of
    /// **Clear context**.
    #[must_use]
    pub(crate) const fn popup_has_keys(&self) -> bool {
        self.model_picker.is_open() || self.clear_context.open
    }

    /// Close the popups that take the keyboard.
    pub(crate) fn close_popups(&mut self) {
        self.close_model_picker();
        self.close_clear_card();
    }

    /// The host says when the command goes out and when its result is known.
    pub(crate) fn set_clear_running(&mut self, running: bool) {
        self.clear_context.running = running;
    }

    pub(crate) const fn clear_running(&self) -> bool {
        self.clear_context.running
    }

    pub(crate) fn note_clear_sent(&mut self, now: Instant) {
        self.clear_context.sent_at = Some(now);
    }

    pub(crate) const fn clear_sent_at(&self) -> Option<Instant> {
        self.clear_context.sent_at
    }

    /// The button **Clear context** of the last frame, in the coordinates of the panel.
    #[must_use]
    pub(crate) const fn last_clear_button_rect(&self) -> Option<Rect> {
        self.clear_context.button_rect
    }

    #[cfg(test)]
    pub(crate) const fn clear_card_screen(&self) -> CardScreen {
        self.clear_context.screen
    }

    /// The composer does not show in this frame.
    pub(super) fn hide_clear_button(&mut self) {
        self.close_clear_card();
        self.clear_context.button_rect = None;
        #[cfg(test)]
        {
            self.clear_context.screen = CardScreen::default();
        }
    }

    fn close_clear_card(&mut self) {
        if self.clear_context.open {
            self.clear_context.open = false;
            self.clear_context.holds_focus = false;
            self.height.clear_picker_lock();
        }
    }

    pub(super) const fn note_clear_button(&mut self, rect: Option<Rect>) {
        self.clear_context.button_rect = rect;
    }

    /// A click on the button. The card gets the keyboard, and the field keeps its height behind it.
    pub(super) fn toggle_clear_card(&mut self, ui: &Ui, text_edit_id: Id, height_focused: bool, panel_active: bool) {
        if self.clear_context.open {
            self.close_clear_card();
            if panel_active {
                return_focus_to_composer(ui.ctx(), self, text_edit_id);
            }
            return;
        }
        self.clear_context.open = true;
        self.clear_context.target = Target::Cancel;
        self.clear_context.holds_focus = false;
        self.height.latch_picker_focus(height_focused);
    }
}

pub(super) fn agent_can_clear(props: &ComposerProps<'_>) -> bool {
    props.agent_kind.and_then(clear_command_for_agent).is_some()
}

/// What the clear does to the conversation of this agent.
pub(super) fn clear_effect(props: &ComposerProps<'_>) -> &'static str {
    let kind = props.agent_kind.unwrap_or(AgentKind::Claude);
    clear_context_effect(kind, props.clear_facts.runs_no_hooks)
}

/// Why the button is off, or `None` when the person may clear the context now.
pub(super) fn clear_refusal(state: &ComposerWidgetState, props: &ComposerProps<'_>) -> Option<ClearContextRefusal> {
    if state.home_offline() {
        return Some(ClearContextRefusal::HomeOffline);
    }
    if props.model_read_only {
        return Some(ClearContextRefusal::ReadOnly);
    }
    if state.clear_context.running {
        return Some(ClearContextRefusal::AlreadyRunning);
    }
    if props.model_change_pending {
        return Some(ClearContextRefusal::ModelChangeRunning);
    }
    let unsent_text = ClearContextRefusal::NotWaiting(ModelSwitchRefusal::TerminalInputNotEmpty);
    clear_context_state_refusal(panel_agent_state(props), props.card_open())
        .or(props.clear_facts.terminal_has_text.then_some(unsent_text))
}

/// Close the card when its reason to be open ended, and take its keys. Returns whether the card had the keyboard at
/// the start of this frame.
pub(super) fn process_clear_card_keys(
    ctx: &egui::Context,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
    text_edit_id: Id,
    enabled: bool,
) -> bool {
    drop_held_enter(ctx, state);
    state.clear_context.tab_pressed = false;
    if !state.clear_context.open {
        return false;
    }
    if !enabled || !props.active || !agent_can_clear(props) || clear_refusal(state, props).is_some() {
        state.close_clear_card();
        if enabled && props.active {
            return_focus_to_composer(ctx, state, text_edit_id);
        }
        return true;
    }
    if ctx.input(|input| input.key_pressed(Key::Escape)) {
        consume_key_event(ctx, Key::Escape);
        state.close_clear_card();
        return_focus_to_composer(ctx, state, text_edit_id);
    } else if ctx.input(|input| input.key_pressed(Key::Tab)) {
        consume_key_event(ctx, Key::Tab);
        state.clear_context.tab_pressed = true;
        state.clear_context.target = match state.clear_context.target {
            Target::Cancel => Target::Clear,
            Target::Clear => Target::Cancel,
        };
    }
    true
}

fn drop_held_enter(ctx: &egui::Context, state: &mut ComposerWidgetState) {
    if !state.clear_context.enter_down {
        return;
    }
    state.clear_context.enter_down = ctx.input_mut(|input| {
        input.events.retain(|event| {
            !matches!(
                event,
                Event::Key {
                    key: Key::Enter,
                    pressed: true,
                    repeat: true,
                    ..
                }
            )
        });
        input.key_down(Key::Enter)
    });
}

fn to_window(ui: &Ui, rect: Rect) -> Rect {
    ui.ctx()
        .layer_transform_to_global(ui.layer_id())
        .map_or(rect, |transform| transform * rect)
}

pub(super) fn show_clear_card(
    ui: &Ui,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
    text_edit_id: Id,
    composer_frame_rect: Rect,
    actions: &mut Vec<ComposerAction>,
) {
    #[cfg(test)]
    {
        let button = state.clear_context.button_rect.map(|rect| to_window(ui, rect));
        state.clear_context.screen = CardScreen {
            button,
            composer: Some(to_window(ui, composer_frame_rect)),
            ..CardScreen::default()
        };
    }
    if !state.clear_context.open {
        return;
    }
    // A row that became too narrow for the button also takes the card away.
    let Some(button) = state.clear_context.button_rect.map(|rect| to_window(ui, rect)) else {
        state.close_clear_card();
        return;
    };
    let ctx = ui.ctx();
    let composer = to_window(ui, composer_frame_rect);
    let shown = Area::new(Id::unique((props.id_salt, "composer_clear_context")))
        .order(Order::Tooltip)
        .pivot(Align2::RIGHT_BOTTOM)
        .fixed_pos(composer.right_top() - egui::vec2(0.0, POPUP_ANCHOR_GAP))
        .constrain_to(ctx.content_rect().shrink(POPUP_WINDOW_MARGIN))
        .interactable(true)
        .show(ctx, |ui| paint_card(ui, clear_effect(props)));
    let card = shown.response.rect;
    let buttons = shown.inner;
    #[cfg(test)]
    {
        let screen = &mut state.clear_context.screen;
        screen.card = Some(card);
        screen.cancel = Some(buttons.cancel.rect);
        screen.clear = Some(buttons.clear.rect);
    }

    if buttons.clear.clicked() {
        actions.push(ComposerAction::ClearContext);
    }
    if buttons.clear.clicked() || buttons.cancel.clicked() {
        state.clear_context.enter_down = ctx.input(|input| input.key_down(Key::Enter));
        state.close_clear_card();
        return_focus_to_composer(ctx, state, text_edit_id);
        return;
    }
    // A press on the button of the row closes the card there.
    if primary_press_pos(ctx).is_some_and(|pos| !card.contains(pos) && !button.contains(pos)) {
        state.close_clear_card();
        return_focus_to_composer(ctx, state, text_edit_id);
        return;
    }
    keep_card_focus(ctx, state, text_edit_id, &buttons);
}

struct CardButtons {
    cancel: egui::Response,
    clear: egui::Response,
}

fn paint_card(ui: &mut Ui, effect: &str) -> CardButtons {
    Frame::new()
        .fill(theme::PANEL_BG())
        .stroke(Stroke::new(1.0, theme::BORDER_STRONG()))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.label(RichText::new(TITLE).size(13.0).color(theme::FG()));
            for sentence in effect.split_inclusive(". ") {
                let sentence = RichText::new(sentence.trim_end());
                ui.label(sentence.size(12.5).color(theme::FG_SOFT()));
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| CardButtons {
                cancel: ui.add(chrome_button(CANCEL)),
                clear: ui.add(primary_button(CLEAR_CONTEXT)),
            })
            .inner
        })
        .inner
}

/// The keyboard stays on one button of the card. A widget outside the composer that takes it, such as the command
/// palette, closes the card.
fn keep_card_focus(ctx: &egui::Context, state: &mut ComposerWidgetState, text_edit_id: Id, buttons: &CardButtons) {
    let (cancel, clear) = (buttons.cancel.id, buttons.clear.id);
    let wanted = match state.clear_context.target {
        Target::Cancel => cancel,
        Target::Clear => clear,
    };
    let focused = ctx.memory(egui::Memory::focused);
    let taken = focused.is_some_and(|id| ![cancel, clear, text_edit_id].contains(&id));
    if taken && state.clear_context.holds_focus && !state.clear_context.tab_pressed {
        state.close_clear_card();
        return;
    }
    state.clear_context.holds_focus = true;
    let locked = ctx.memory_mut(|mem| {
        if focused != Some(wanted) {
            mem.request_focus(wanted);
        }
        mem.set_focus_lock_filter(
            wanted,
            EventFilter {
                tab: true,
                horizontal_arrows: true,
                vertical_arrows: true,
                escape: true,
            },
        );
        mem.had_focus_last_frame(wanted)
    });
    if !locked {
        ctx.request_repaint();
    }
}
