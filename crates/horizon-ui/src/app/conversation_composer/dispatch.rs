//! Observe an ordinary mirrored paste and its delayed Enter. All initial
//! writes still pass through the same composer and interrupt guards.

use crate::conversation_composer::ComposerWidgetState;
use crate::conversation_composer::card_space::answer_sign::AnswerKeys;
use egui::Context;
use horizon_conversation::{
    AgentKind, ComposerAction, ComposerDraft, ComposerError, ConversationDocument, DelayedWrite, SUBMIT_ENTER_BYTES,
};
use horizon_core::PanelId;
use horizon_core::sync::SyncInputDispatch;
use horizon_core::{
    InterruptDecision, InterruptPath, OutgoingPanelAction, PanelAgentState, PanelView, active_permission,
    active_question, active_status_text, classify_interrupt_like_action, completes_card,
};
use std::path::PathBuf;
use std::time::Instant;

use super::{ComposerPtyWrite, HorizonApp, live_panel_agent_state_from_board};

/// An ordinary message of the person, with the Enter that follows its paste.
#[derive(Clone, Copy)]
pub(super) struct OutgoingMessage<'a> {
    pub draft: &'a ComposerDraft,
    pub enter: &'a DelayedWrite,
    pub kind: AgentKind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Dispatched {
    No,
    Yes,
    /// The home writes the Enter of this message.
    WithEnter,
}

impl From<bool> for Dispatched {
    fn from(sent: bool) -> Self {
        if sent { Self::Yes } else { Self::No }
    }
}

/// Whether the system still brings the text of a paste for `panel`.
pub(in crate::app) fn native_paste_pending(ctx: &Context, panel: PanelId) -> bool {
    #[cfg(target_os = "linux")]
    return crate::input::ObservedKeyboardInputs::pending_native_paste(ctx, panel);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (ctx, panel);
        false
    }
}

/// `Some`: `action` chooses an option that the person finishes in the terminal, so it does not answer the card.
/// `Some(true)`: its key can be text for the plan field, so it gets no key.
pub(super) fn choice_in_terminal(action: &ComposerAction, doc: Option<&ConversationDocument>) -> Option<bool> {
    let ComposerAction::AnswerPermission { option } = action else {
        return None;
    };
    active_permission(doc)
        .filter(|prompt| prompt.choice_needs_terminal(*option))
        .map(|prompt| prompt.choice_writes_no_key(*option))
}

impl HorizonApp {
    pub(in crate::app) fn write_composer_pty_bytes(
        &mut self,
        ctx: Option<&Context>,
        write: &ComposerPtyWrite<'_>,
    ) -> bool {
        self.dispatch_composer_bytes(ctx, write, None) != Dispatched::No
    }

    /// Single guarded PTY write path for every conversation composer action
    /// and model-switch step.
    ///
    /// Classifies every outgoing action through [`classify_interrupt_like_action`]
    /// and applies the panel's Stop guard before writing bytes to the PTY.
    /// Returns [`Dispatched::No`] when the bytes were swallowed or when the
    /// target panel no longer exists.
    pub(super) fn dispatch_composer_bytes(
        &mut self,
        ctx: Option<&Context>,
        write: &ComposerPtyWrite<'_>,
        message: Option<OutgoingMessage<'_>>,
    ) -> Dispatched {
        let interrupt_path = classify_interrupt_like_action(OutgoingPanelAction::Composer {
            action: write.action,
            effective_state: write.agent_state,
            status_active: active_status_text(write.current_doc).is_some(),
        });
        if interrupt_path.is_some_and(|path| path != InterruptPath::CardOrOverlay)
            && self.clear_keeps_interrupt_out(write)
        {
            return Dispatched::No;
        }
        if let Some(path) = interrupt_path
            && self.apply_stop_guard(ctx, write.panel_id, path, write.current_doc, write.now)
                == InterruptDecision::Swallow
        {
            return Dispatched::No;
        }
        if matches!(write.action, ComposerAction::OpenQueuedQuestions)
            && let Some((node, remote)) = self.sync.remote_panel_key(write.panel_id)
        {
            let generation = self
                .panel_render_caches
                .conversation_composers
                .get(&write.panel_id)
                .and_then(ComposerWidgetState::question_generation);
            return match (self.sync.subscriber(), write.current_doc, generation) {
                (Some(sub), Some(doc), Some(group)) => sub.open_queued_questions(&node, &remote, doc, group).into(),
                _ => Dispatched::No,
            };
        }
        if let Some(sent) = self.answer_mirrored_question(write) {
            if let Some(ctx) = ctx {
                ctx.request_repaint();
            }
            return sent.into();
        }
        // The files of a Send on a mirrored panel are paths on the home. They name no file of this device, so
        // they must not join the files that this device can read for the panel.
        let files_are_local = !self.sync.is_mirror_panel(write.panel_id);
        let Some(panel) = self.board.panel_mut(write.panel_id) else {
            return Dispatched::No;
        };
        if files_are_local && let ComposerAction::Submit { attachments, .. } = write.action {
            for asset in attachments {
                panel.record_attached_file(PathBuf::from(asset.as_str()));
            }
        }
        if !files_are_local && let Some(message) = message {
            return self.send_as_one_input(write, message).unwrap_or_else(|| {
                if write.agent_state == PanelAgentState::Working && !message.kind.accepts_message_while_working() {
                    Dispatched::No
                } else {
                    self.send_mirrored_paste(write.panel_id, write.bytes, message.draft)
                        .into()
                }
            });
        }
        let plan_field = choice_in_terminal(write.action, write.current_doc);
        if plan_field != Some(true) {
            panel.write_input(write.bytes);
        }
        if let (Some(_), Some(ctx)) = (plan_field, ctx) {
            self.show_terminal_view(ctx, write.panel_id);
        }
        Dispatched::Yes
    }

    /// Show the terminal of the panel, with the keyboard in it.
    pub(super) fn show_terminal_view(&mut self, ctx: &Context, panel_id: PanelId) {
        if let Some(panel) = self.board.panel_mut(panel_id) {
            panel.set_view(PanelView::Terminal);
        }
        self.sync_composer_focus_for_view(ctx, panel_id, PanelView::Terminal);
        ctx.request_repaint();
    }

    /// Send the answer of a question card on a mirrored panel. A choice has the name of its question, so the home can
    /// refuse a choice that arrives late. The card shows the result. `None`: `write` is another write.
    fn answer_mirrored_question(&mut self, write: &ComposerPtyWrite<'_>) -> Option<bool> {
        if !matches!(write.agent_state, PanelAgentState::QuestionOpen(_)) {
            return None;
        }
        let completes = completes_card(write.action, write.agent_state);
        let option = match write.action {
            ComposerAction::AnswerQuestion { option } => Some(*option),
            // The own answer of the person is a message of the composer.
            ComposerAction::Submit { .. } => return None,
            _ if completes => None,
            _ => return None,
        };
        let (node, remote) = self.sync.remote_panel_key(write.panel_id)?;
        let subscriber = self.sync.subscriber()?;
        let composer = self.panel_render_caches.conversation_composers.get_mut(&write.panel_id);
        let question = active_question(write.current_doc);
        let keys = match (question, option) {
            // The home can publish another question between the paint of the card and this write.
            (Some(question), Some(option)) if composer.as_ref().is_some_and(|c| c.last_card_shows(question)) => {
                let receipt = subscriber.answer_question(&node, &remote, question, option, write.bytes);
                receipt.map_or(AnswerKeys::NotQueued, |receipt| AnswerKeys::Queued {
                    receipt,
                    compared: subscriber.hub_reads_answers(),
                })
            }
            (_, Some(_)) => AnswerKeys::OtherQuestion,
            (_, None) => {
                let terminal = self.board.panel(write.panel_id)?.terminal()?;
                match terminal.write_input_with_receipt(write.bytes) {
                    SyncInputDispatch::Tracked(receipt) => AnswerKeys::Queued {
                        receipt,
                        compared: false,
                    },
                    SyncInputDispatch::Refused => AnswerKeys::NotQueued,
                    SyncInputDispatch::Untracked => return Some(true),
                }
            }
        };
        let sent = matches!(keys, AnswerKeys::Queued { .. });
        if let (Some(composer), Some(question)) = (composer, question) {
            composer.note_mirrored_answer(write.now, question, keys, completes);
        }
        Some(sent)
    }

    /// Send the text of a message. Its Enter follows as a second input.
    pub(super) fn send_mirrored_paste(&mut self, panel_id: PanelId, paste: &[u8], draft: &ComposerDraft) -> bool {
        let Some(terminal) = self.board.panel(panel_id).and_then(|panel| panel.terminal()) else {
            return false;
        };
        let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&panel_id) else {
            return false;
        };
        match terminal.write_input_with_receipt(paste) {
            SyncInputDispatch::Refused => false,
            SyncInputDispatch::Untracked => true,
            SyncInputDispatch::Tracked(paste) => {
                composer.deliveries.begin(terminal.instance_id(), paste, draft);
                true
            }
        }
    }

    pub(super) fn cancel_delivery(&mut self, panel_id: PanelId) {
        if let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&panel_id) {
            composer.deliveries.cancel();
        }
    }

    /// The person sends a message or stops the agent. No older input of the panel expects its Enter after this.
    pub(super) fn forget_older_input(&mut self, panel_id: PanelId) {
        if let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&panel_id) {
            composer.deliveries.cancel();
            composer.deliveries.forget_answer_enter();
        }
    }

    pub(super) fn keep_unwritten_draft(&mut self, ctx: &Context, panel_id: PanelId, draft: Option<ComposerDraft>) {
        if let Some(draft) = draft
            && let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&panel_id)
        {
            let pasting = native_paste_pending(ctx, panel_id);
            composer.keep_after_canceled_enter(ctx, pasting, draft);
        }
    }

    /// The reason of the home, if it refused the text of the message that still waits for its Enter.
    pub(super) fn waiting_delivery_refusal(&self, panel_id: PanelId) -> Option<String> {
        let composer = self.panel_render_caches.conversation_composers.get(&panel_id)?;
        let (node, remote) = self.sync.remote_panel_key(panel_id)?;
        let subscriber = self.sync.subscriber()?;
        composer
            .deliveries
            .waiting_refusal(Some((subscriber, node.as_str(), remote.as_str())))
    }

    /// False means the key was refused. A pending or lost receipt is
    /// not a refusal and must never restore a draft after it was sent.
    pub(super) fn write_delayed_composer_step(&mut self, panel_id: PanelId, bytes: &[u8], now: Instant) -> bool {
        if self.has_pending_model_switch(panel_id) {
            let live_state = live_panel_agent_state_from_board(&self.board, &self.sync, panel_id, now);
            if let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&panel_id) {
                composer.deliveries.cancel();
                composer.set_canceled_enter(&ComposerError::ModelSwitchInFlight, live_state);
            }
            return false;
        }
        let Some(panel) = self.board.panel_mut(panel_id) else {
            self.cancel_delivery(panel_id);
            return false;
        };
        let composer = self.panel_render_caches.conversation_composers.get_mut(&panel_id);
        let composer = match composer {
            Some(composer) if composer.deliveries.waiting() => composer,
            composer => {
                let write = || match panel.terminal() {
                    Some(terminal) => terminal.write_input_with_receipt(bytes),
                    None => SyncInputDispatch::Refused,
                };
                let ends_answer = bytes == SUBMIT_ENTER_BYTES && composer.is_some_and(|c| c.send_answer_enter(write));
                if !ends_answer {
                    panel.write_input(bytes);
                }
                return true;
            }
        };
        let key = self.sync.remote_panel_key(panel_id);
        let target = key
            .as_ref()
            .and_then(|(node, remote)| self.sync.subscriber().map(|sub| (sub, node.as_str(), remote.as_str())));
        let result = panel
            .terminal()
            .filter(|terminal| composer.deliveries.can_finish(terminal.instance_id(), target))
            .map_or(SyncInputDispatch::Refused, |terminal| {
                terminal.write_input_with_receipt(bytes)
            });
        let refused = matches!(result, SyncInputDispatch::Refused);
        if bytes != SUBMIT_ENTER_BYTES && !refused {
            // The key to the Submit row of a multi-select question. The Enter that ends the message comes next.
            return true;
        }
        let reason = composer.deliveries.waiting_refusal(target).filter(|_| refused);
        if !composer.deliveries.finish(result, now) {
            self.delayed_composer_writes.cancel_panel(panel_id);
            composer.set_submit_error(
                reason.unwrap_or_else(|| "Delivery unknown. Check the terminal before sending again.".to_owned()),
            );
        }
        !refused
    }
}
