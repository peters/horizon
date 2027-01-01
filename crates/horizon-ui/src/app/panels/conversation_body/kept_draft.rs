//! The composer during a fallback from Conversation view to Terminal view.
//!
//! A fallback never gives the draft or the keyboard to the agent. While the
//! composer holds a draft, or holds keyboard focus with typed text, it stays
//! docked under the terminal with one quiet line that explains the state.
//!
//! A focused composer also stays when the terminal can show a prompt of the
//! agent. A letter of the next message must not choose an option there.
//!
//! An agent that draws its own full screen and reports its turn has no other
//! Conversation view. Its composer always stands below the terminal, with the
//! messages that wait for the agent (`CONV-357`).

use std::borrow::Cow;
use std::collections::HashMap;
use std::time::Instant;

use egui::{Align2, FontId, Rect, Ui, pos2};
use horizon_conversation::{ComposerAction, ComposerAttachment};
use horizon_core::agent_work::AgentModelInUse;
use horizon_core::conversation_assets::ConversationImageWorker;
use horizon_core::sync::SyncAgentModelCatalog;
use horizon_core::{
    AgentProcessLife, ConversationFallback, ModelChangeState, Panel, PanelAgentState, PanelId, RepaintHook,
    ReportedTurn, agent_definition, derive_agent_state_with_status,
};

use super::composer::{
    COMPOSER_BOTTOM_MARGIN, COMPOSER_TOP_GAP, ComposerShowInput, clamp_reserved_composer_height,
    composer_inner_horizontal_bounds, show_conversation_composer,
};
use super::images::{PanelComposerAttachmentImageCache, resolve_composer_attachment_thumbs};
use super::input::{click_claims_field, order_field_keys, primary_press_inside};
use super::live_state::{inactive_mirror_state, panel_process_life_and_alt_screen};
use super::{repaint_when_due, waiting};
use crate::conversation_composer::enter_order::OpenCard;
use crate::conversation_composer::{self, ComposerFrameLayout, ComposerLayoutInput, ComposerWidgetState, FieldText};
use crate::conversation_view::style::{ViewColumns, ViewPlacement};
use crate::terminal_widget::{stop_guard_now, terminal_can_take_keys};
use crate::theme;

/// The line above the docked composer.
const KEPT_DRAFT_NOTICE: &str = "Conversation view is not available for this output. Your draft is kept.";
/// The line above the docked composer while the agent waits for an approval.
const OPEN_APPROVAL_NOTICE: &str = "The agent waits for an approval in the terminal. Your draft is kept.";
/// What the empty field says while a full-screen agent asks in the terminal above it.
const DRAFT_WHILE_ASKED: &str = "Draft next message";
const NOTICE_FONT_SIZE: f32 = 11.5;
const NOTICE_HEIGHT: f32 = 20.0;

/// What the composer does on one fallback frame.
pub(in crate::app::panels) enum FallbackComposer {
    /// No composer. The terminal owns the body and the keys.
    Plain,
    /// The composer gave up keyboard focus on this frame. The terminal owns
    /// the body, but it must take no key until the next frame.
    Released,
    /// The composer stays docked under the terminal.
    Docked(DockedComposerFrame),
}

/// Result of one frame of the docked composer.
pub(in crate::app::panels) struct DockedComposerFrame {
    /// The part of the body that the terminal fills.
    pub(in crate::app::panels) terminal_rect: Rect,
    /// The composer holds the keyboard. The terminal takes no keys.
    pub(in crate::app::panels) composer_holds_keys: bool,
    pub(in crate::app::panels) clicked: bool,
    pub(in crate::app::panels) composer_actions: Vec<ComposerAction>,
    pub(in crate::app::panels) preview_attachment: Option<ComposerAttachment>,
    pub(in crate::app::panels) agent_state: PanelAgentState,
}

/// Inputs of the docked composer that the panel body owns.
pub(in crate::app::panels) struct FallbackComposerInput<'a> {
    pub(in crate::app::panels) is_focused: bool,
    pub(in crate::app::panels) interactive: bool,
    pub(in crate::app::panels) pointer_interactive: bool,
    pub(in crate::app::panels) remote_fallback: Option<ConversationFallback>,
    pub(in crate::app::panels) turn_above_field: Option<ReportedTurn>,
    /// The agent runs on this computer.
    pub(in crate::app::panels) local: bool,
    pub(in crate::app::panels) working_queue_supported: bool,
    pub(in crate::app::panels) file_drop_hovered: bool,
    pub(in crate::app::panels) model_catalog: Option<&'a SyncAgentModelCatalog>,
    pub(in crate::app::panels) model_in_use: Option<&'a AgentModelInUse>,
    pub(in crate::app::panels) model_change: Option<&'a ModelChangeState>,
    pub(in crate::app::panels) model_read_only: bool,
    pub(in crate::app::panels) composer_image_caches: &'a mut HashMap<PanelId, PanelComposerAttachmentImageCache>,
    pub(in crate::app::panels) image_worker: &'a ConversationImageWorker,
    pub(in crate::app::panels) repaint_hook: &'a RepaintHook,
    pub(in crate::app::panels) frame_index: u64,
}

fn frame_has_typed_text(ui: &Ui) -> bool {
    ui.input(|input| {
        input.events.iter().any(|event| {
            matches!(
                event,
                egui::Event::Text(_) | egui::Event::Paste(_) | egui::Event::Ime(_)
            )
        })
    })
}

/// Decide what the composer does on this fallback frame, and show it when it
/// stays docked. Call this before the terminal body of the same frame.
pub(in crate::app::panels) fn show_fallback_composer(
    ui: &mut Ui,
    panel: &mut Panel,
    composer: &mut ComposerWidgetState,
    input: &mut FallbackComposerInput<'_>,
) -> FallbackComposer {
    let composer_active = input.is_focused && input.interactive;
    let held_focus = composer.has_focus(ui.ctx());
    let holds_focus = composer_active && held_focus;
    if holds_focus {
        // Keys can wait from the last frame of Conversation view.
        order_field_keys(ui, composer, OpenCard::NONE);
    } else {
        composer.keep_waiting_text();
    }
    if let Some(turn) = input.turn_above_field {
        if composer_active {
            let asks = turn == ReportedTurn::Asks;
            composer.settle_keys_below_terminal(ui.ctx(), asks, terminal_can_take_keys(ui, panel.id));
        }
        return show_docked_composer(ui, panel, composer, input, composer_active);
    }
    let keeps_keys = terminal_can_show_a_prompt(input.remote_fallback) || frame_has_typed_text(ui);
    if !composer.stays_docked_in_fallback(holds_focus, keeps_keys) {
        composer.set_docked_in_fallback(false);
        if !held_focus {
            return FallbackComposer::Plain;
        }
        composer.release_focus(ui.ctx());
        return FallbackComposer::Released;
    }
    show_docked_composer(ui, panel, composer, input, composer_active)
}

/// The home sends no document while the agent waits for an approval or while a
/// question form is open. An older hub can report an approval as `Unavailable`.
pub(super) const fn terminal_can_show_a_prompt(remote: Option<ConversationFallback>) -> bool {
    matches!(
        remote,
        Some(ConversationFallback::ApprovalOpen | ConversationFallback::Unavailable)
    )
}

/// The home can report an exit or a wait before the terminal grid changes.
fn fallback_agent_state(
    panel: &Panel,
    remote: Option<ConversationFallback>,
    turn: Option<ReportedTurn>,
) -> PanelAgentState {
    if let Some(state) = inactive_mirror_state(remote) {
        return state;
    }
    let (process_life, alternate_screen) = match remote {
        Some(reason) => (AgentProcessLife::Alive, reason == ConversationFallback::AlternateScreen),
        None => panel_process_life_and_alt_screen(panel, false, true),
    };
    derive_agent_state_with_status(None, process_life, alternate_screen, panel.agent_status()).with_reported_turn(turn)
}

fn paint_notice(ui: &Ui, body_rect: Rect, left: f32, notice_top: f32, text: &str) {
    ui.painter().with_clip_rect(body_rect).text(
        pos2(left, notice_top + NOTICE_HEIGHT * 0.5),
        Align2::LEFT_CENTER,
        text,
        FontId::proportional(NOTICE_FONT_SIZE),
        theme::FG_DIM(),
    );
}

impl FallbackComposerInput<'_> {
    fn agent_asks(&self) -> bool {
        self.turn_above_field == Some(ReportedTurn::Asks)
    }

    /// Show the messages that wait for the full-screen agent at the bottom of its terminal. Returns the rest of it.
    fn show_waiting(
        &self,
        ui: &mut Ui,
        panel: &Panel,
        composer: &mut ComposerWidgetState,
        plan: &DockPlan,
        agent: &str,
        now: Instant,
    ) -> Rect {
        let can_change = !self.model_read_only && !composer.home_offline();
        repaint_when_due(ui, panel.stop_guard().next_wake(now), now);
        waiting::show(
            ui,
            ui.scope_id().with(("waiting_messages", panel.id.0)),
            plan.terminal_rect,
            &plan.columns,
            &mut composer.waiting,
            &waiting::WaitingInput {
                agent,
                local: self.local,
                can_change,
                asks: self.agent_asks(),
                interactive: self.pointer_interactive,
                now,
            },
        )
    }

    /// A click into the terminal moves the keyboard there. The draft stays, and the composer of a full-screen agent too.
    fn composer_stays_after_terminal_click(&self, ui: &Ui, composer: &mut ComposerWidgetState) -> bool {
        let stays = self.turn_above_field.is_some();
        if stays {
            composer.give_keys_to_terminal(ui.ctx(), self.agent_asks());
        } else {
            composer.hide_in_fallback(ui.ctx());
        }
        stays
    }

    /// The line above the docked composer. An agent with the field below its terminal needs one only for a question.
    fn docked_notice(&self, agent: &str) -> Option<Cow<'static, str>> {
        if self.turn_above_field.is_some() {
            let line = || format!("{agent} waits for your answer in the terminal.").into();
            return self.agent_asks().then(line);
        }
        Some(if self.remote_fallback == Some(ConversationFallback::ApprovalOpen) {
            OPEN_APPROVAL_NOTICE.into()
        } else {
            KEPT_DRAFT_NOTICE.into()
        })
    }

    fn terminal_rect(&self, mut available: Rect) -> Rect {
        if self.remote_fallback == Some(ConversationFallback::AgentExited) && available.height() >= NOTICE_HEIGHT {
            available.max.y -= NOTICE_HEIGHT;
        }
        available
    }

    /// Keep the notice outside the terminal's paint and hit areas.
    pub(in crate::app::panels) fn show_ended_notice(&self, ui: &Ui, available: Rect, left: f32) -> Rect {
        let terminal = self.terminal_rect(available);
        if terminal.bottom() < available.bottom() {
            paint_notice(
                ui,
                available,
                left,
                terminal.bottom(),
                PanelAgentState::Exited.composer_placeholder(None),
            );
        }
        terminal
    }
}

struct ComposerDockState<'a> {
    id_salt: &'a str,
    active: bool,
    enabled: bool,
    file_drop_hovered: bool,
    notice_height: f32,
}

/// Where the terminal, the notice line and the docked composer go.
struct DockPlan {
    body_rect: Rect,
    columns: ViewColumns,
    field_text: FieldText,
    composer_inner_x_min: f32,
    composer_inner_x_max: f32,
    planned_layout: ComposerFrameLayout,
    reserved_h: f32,
    notice_top: f32,
    terminal_rect: Rect,
    composer_outer_rect: Rect,
}

fn plan_dock(ui: &Ui, panel: &Panel, composer: &mut ComposerWidgetState, state: &ComposerDockState<'_>) -> DockPlan {
    let body_rect = ui.available_rect_before_wrap();
    let zoom = panel.conversation_text_size().factor();
    // The terminal above has no turn outline, so the composer has the whole width.
    let columns = ViewColumns::for_view(body_rect.width(), zoom)
        .without_outline()
        .placed(ViewPlacement::of(ui.ctx(), body_rect));
    let field_text = FieldText::for_body_size(columns.layout.body_size, ui.ctx().pixels_per_point());
    let (composer_inner_x_min, composer_inner_x_max) = composer_inner_horizontal_bounds(body_rect, &columns);
    let planned_layout = composer.plan_frame_layout(
        ui,
        ComposerLayoutInput {
            id_salt: state.id_salt,
            active: state.active,
            enabled: state.enabled,
            panel_height: body_rect.height(),
            composer_width: composer_inner_x_max - composer_inner_x_min,
            file_drop_hovered: state.file_drop_hovered,
            field_text,
            outer_margin: COMPOSER_TOP_GAP + COMPOSER_BOTTOM_MARGIN,
            // The docked composer shows no card.
            card_open: false,
        },
    );
    let reserved_h = clamp_reserved_composer_height(
        planned_layout.predicted_composer_height + COMPOSER_TOP_GAP + COMPOSER_BOTTOM_MARGIN,
        body_rect.height(),
    );
    let split_y = (body_rect.max.y - reserved_h).max(body_rect.min.y);
    let notice_top = (split_y - state.notice_height).max(body_rect.min.y);
    DockPlan {
        body_rect,
        columns,
        field_text,
        composer_inner_x_min,
        composer_inner_x_max,
        planned_layout,
        reserved_h,
        notice_top,
        terminal_rect: Rect::from_min_max(body_rect.min, pos2(body_rect.max.x, notice_top)),
        composer_outer_rect: Rect::from_min_max(pos2(body_rect.min.x, split_y), body_rect.max),
    }
}

fn show_docked_composer(
    ui: &mut Ui,
    panel: &mut Panel,
    composer: &mut ComposerWidgetState,
    input: &mut FallbackComposerInput<'_>,
    composer_active: bool,
) -> FallbackComposer {
    let now = stop_guard_now(ui.ctx());
    let raw_state = fallback_agent_state(panel, input.remote_fallback, input.turn_above_field);
    let agent_state = (panel.stop_guard()).effective_agent_state(raw_state, panel.agent_status(), None, now);
    let agent = agent_definition(panel.kind).map_or("The agent", |agent| agent.display_name);
    let notice = input.docked_notice(agent);
    let composer_enabled = agent_state.is_live();
    let id_salt = format!("panel_{}", panel.id.0);
    let mut plan = plan_dock(
        ui,
        panel,
        composer,
        &ComposerDockState {
            id_salt: &id_salt,
            active: composer_active,
            enabled: composer_enabled,
            file_drop_hovered: input.file_drop_hovered,
            notice_height: if notice.is_some() { NOTICE_HEIGHT } else { 0.0 },
        },
    );
    if input.turn_above_field.is_some() {
        plan.terminal_rect = input.show_waiting(ui, panel, composer, &plan, agent, now);
    }

    let clicked_terminal =
        input.pointer_interactive && primary_press_inside(ui, input.terminal_rect(plan.terminal_rect));
    if clicked_terminal && !input.composer_stays_after_terminal_click(ui, composer) {
        return FallbackComposer::Plain;
    }
    let click_claims = click_claims_field(ui, plan.composer_outer_rect, composer.has_focus(ui.ctx()));
    let clicked_composer = composer_active && input.pointer_interactive && click_claims;
    if clicked_composer && !composer.wants_focus() && !composer.has_focus(ui.ctx()) {
        composer.request_focus();
    }

    let terminal_rect = paint_docked_notices(ui, input, &plan, notice.as_deref());
    let attachment_thumbs = resolve_composer_attachment_thumbs(
        ui,
        panel.id,
        &composer.draft.attachments,
        input.composer_image_caches,
        input.image_worker,
        input.repaint_hook,
        input.frame_index,
    );
    let composer_wanted_focus = composer.wants_focus();
    let output = show_conversation_composer(
        ui,
        panel,
        composer,
        &ComposerShowInput {
            id_salt: &id_salt,
            composer_kbd_id: conversation_composer::composer_text_edit_id(&id_salt),
            agent_state,
            stop_behind_card: false,
            composer_active,
            composer_enabled,
            working_queue_supported: input.working_queue_supported,
            sending_hint: input.agent_asks().then_some(DRAFT_WHILE_ASKED),
            remote_prompt_suggestion: None,
            remote_fallback: input.remote_fallback,
            model_catalog: input.model_catalog,
            model_in_use: input.model_in_use,
            model_change: input.model_change,
            model_read_only: input.model_read_only,
            question: None,
            permission_prompt: None,
            file_drop_hovered: input.file_drop_hovered,
            now,
            clip_rect: plan.body_rect,
            composer_outer_rect: plan.composer_outer_rect,
            composer_inner_x_min: plan.composer_inner_x_min,
            composer_inner_x_max: plan.composer_inner_x_max,
            reserved_h: plan.reserved_h,
            field_text: plan.field_text,
            planned_layout: plan.planned_layout,
            clicked_composer,
            preserve_composer_focus: false,
            attachment_thumbs: &attachment_thumbs,
        },
    );
    let sent = output
        .actions
        .iter()
        .any(|action| matches!(action, ComposerAction::Submit { .. }));
    // The composer leaves when the person sends. A refused Send keeps the
    // draft, and the draft keeps the composer. The home refuses a message for
    // an open prompt later, so the composer keeps the keyboard until then.
    composer.set_docked_in_fallback(
        !sent || input.turn_above_field.is_some() || terminal_can_show_a_prompt(input.remote_fallback),
    );
    let composer_holds_keys = composer_active
        && (output.has_focus
            || output.focus_released
            || output.model_picker_active
            || clicked_composer
            || composer_wanted_focus);
    FallbackComposer::Docked(DockedComposerFrame {
        terminal_rect,
        composer_holds_keys,
        clicked: input.pointer_interactive && primary_press_inside(ui, plan.body_rect),
        composer_actions: output.actions,
        preview_attachment: output.preview_attachment,
        agent_state,
    })
}

fn paint_docked_notices(ui: &Ui, input: &FallbackComposerInput<'_>, plan: &DockPlan, notice: Option<&str>) -> Rect {
    let terminal_rect = input.show_ended_notice(ui, plan.terminal_rect, plan.composer_inner_x_min);
    if let Some(text) = notice.filter(|_| plan.composer_outer_rect.min.y - plan.notice_top >= NOTICE_HEIGHT) {
        paint_notice(ui, plan.body_rect, plan.composer_inner_x_min, plan.notice_top, text);
    }
    terminal_rect
}
