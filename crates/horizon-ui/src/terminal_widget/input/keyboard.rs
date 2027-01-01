use std::collections::VecDeque;

use alacritty_terminal::term::TermMode;
use egui::Key;
use horizon_conversation::AgentKind;
use horizon_core::{
    AgentStatus, InterruptDecision, InterruptPath, OutgoingPanelAction, Panel, PanelKind, ReportedTurn,
    ShortcutBinding, ShortcutKey, ShortcutModifiers, SshConnectionStatus, Terminal, classify_interrupt_like_action,
    stops_agent,
};

use super::super::grid_viewport::GridViewport;
use super::super::ime::{prepare_terminal_keyboard_events, store_terminal_ime_enabled, terminal_ime_enabled};
use super::super::scroll_state::{
    TerminalScrollState, VerticalReattach, scroll_rows_optional_viewport, scroll_terminal_to_search_match,
    set_rows_optional_viewport,
};
use super::super::{PendingTerminalPathPaste, TerminalKeyboardContext};
use crate::app::shortcuts::shortcut_event_matches;
use crate::clipboard_image::PasteDestination;
use crate::input::{self, TerminalInputEvent};
#[cfg(test)]
use crate::primary_selection::PrimarySelection;

#[cfg(test)]
const TEST_STOP_GUARD_CLOCK_KEY: &str = "horizon_test_stop_guard_now";

/// Current monotonic clock for [`horizon_core::StopGuard`] checks.
/// In production this is `Instant::now()`; tests can inject a deterministic
/// clock via [`set_test_stop_guard_now`].
#[must_use]
pub(crate) fn stop_guard_now(ctx: &egui::Context) -> std::time::Instant {
    #[cfg(test)]
    {
        if let Some(Some(now)) =
            ctx.data(|data| data.get_temp::<Option<std::time::Instant>>(egui::Id::unique(TEST_STOP_GUARD_CLOCK_KEY)))
        {
            return now;
        }
    }
    let _ = ctx;
    std::time::Instant::now()
}

/// Inject or clear a deterministic clock for [`stop_guard_now`] in UI tests.
#[cfg(test)]
pub(crate) fn set_test_stop_guard_now(ctx: &egui::Context, now: Option<std::time::Instant>) {
    ctx.data_mut(|data| {
        data.insert_temp(egui::Id::unique(TEST_STOP_GUARD_CLOCK_KEY), now);
    });
}

pub(crate) const SSH_RECONNECT_SHORTCUT: ShortcutBinding =
    ShortcutBinding::new(ShortcutModifiers::PRIMARY_SHIFT, ShortcutKey::Letter('R'));

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct KeyboardInputOutcome {
    pub(crate) reconnect_requested: bool,
    pub(crate) wrote_pty_input: bool,
}

pub(crate) fn handle_terminal_keyboard_input(
    ui: &egui::Ui,
    terminal_id: egui::Id,
    panel: &mut Panel,
    keyboard: &mut TerminalKeyboardContext<'_>,
    viewport: Option<&mut GridViewport>,
    scroll_state: Option<&mut TerminalScrollState>,
) -> KeyboardInputOutcome {
    if keyboard.local_ssh_reconnect_enabled
        && disconnected_ssh_reconnect_requested(panel.kind, panel.ssh_status(), keyboard.keyboard_events)
    {
        return KeyboardInputOutcome {
            reconnect_requested: true,
            wrote_pty_input: false,
        };
    }

    let panel_id = panel.id;
    let now = stop_guard_now(ui.ctx());
    let card_or_overlay_open = panel.conversation().has_active_card_or_overlay();
    let terminal_interrupt_allowed = panel
        .stop_guard()
        .decide_interrupt(InterruptPath::for_terminal_handler(card_or_overlay_open), now)
        != InterruptDecision::Swallow;
    let reports_work = panel.terminal().and_then(Terminal::reported_turn) == Some(ReportedTurn::Works);
    let works = reports_work || (panel.agent_status() == AgentStatus::Working && !card_or_overlay_open);
    let working_agent = panel.kind.conversation_agent_kind().filter(|_| works);
    let Some(terminal) = panel.terminal_mut() else {
        return KeyboardInputOutcome::default();
    };
    let mode = terminal.mode();
    let ime_enabled = terminal_ime_enabled(ui, terminal_id);
    let events = prepare_terminal_keyboard_events(keyboard.keyboard_events, ime_enabled);
    let mut dispatch = KeyboardDispatch {
        ui,
        panel_id,
        terminal,
        mode,
        forwarder: KeyboardInputForwarder::default(),
        ime_enabled,
        card_or_overlay_open,
        working_agent,
        terminal_interrupt_allowed,
        wrote_pty_input: false,
        keyboard,
        viewport,
        scroll_state,
    };

    for (idx, event) in events.iter().enumerate() {
        if dispatch.handle_event(event) {
            if let Some(out) = dispatch.keyboard.pasted_path_out.as_deref_mut() {
                out.deferred_events.extend(events[idx + 1..].iter().cloned());
            }
            break;
        }
    }

    let emission = dispatch.forwarder.finish();
    if dispatch.allows_terminal_bytes(&emission.bytes) {
        if !emission.bytes.is_empty()
            && !dispatch.keyboard.input_blocked
            && let Some(now) = dispatch.keyboard.predictive_echo_now
        {
            record_predicted_bytes(dispatch.terminal, &emission.bytes, now);
        }
        dispatch.write_or_block(&emission.bytes);
    }

    store_terminal_ime_enabled(ui, terminal_id, dispatch.ime_enabled);

    KeyboardInputOutcome {
        reconnect_requested: false,
        wrote_pty_input: dispatch.wrote_pty_input,
    }
}

struct KeyboardDispatch<'a, 'b> {
    ui: &'a egui::Ui,
    panel_id: horizon_core::PanelId,
    terminal: &'a mut horizon_core::Terminal,
    mode: TermMode,
    forwarder: KeyboardInputForwarder,
    ime_enabled: bool,
    card_or_overlay_open: bool,
    /// The agent whose turn is open, with no card or menu in front of it.
    working_agent: Option<AgentKind>,
    terminal_interrupt_allowed: bool,
    wrote_pty_input: bool,
    keyboard: &'a mut TerminalKeyboardContext<'b>,
    viewport: Option<&'a mut GridViewport>,
    scroll_state: Option<&'a mut TerminalScrollState>,
}

impl KeyboardDispatch<'_, '_> {
    /// Processes one event. Returns `true` when a pasted-path candidate was
    /// captured for off-UI-thread validation and remaining events in this frame
    /// must be deferred to preserve input order.
    fn handle_event(&mut self, event: &TerminalInputEvent) -> bool {
        match &event.event {
            // A non-empty preedit marks an active composition; an empty
            // preedit means the IME was dismissed.
            egui::Event::Ime(egui::ImeEvent::Preedit { text, .. }) => {
                self.ime_enabled = !text.is_empty();
            }
            egui::Event::Text(text) | egui::Event::Ime(egui::ImeEvent::Commit(text)) => {
                if matches!(&event.event, egui::Event::Ime(egui::ImeEvent::Commit(_))) {
                    self.ime_enabled = false;
                }
                let emission = self.forwarder.on_text(text, self.mode);
                if self.allows_terminal_bytes(&emission.bytes) {
                    if emission.clears_selection && !self.keyboard.input_blocked {
                        self.terminal.clear_selection();
                    }
                    self.record_predicted_text(text, &emission.bytes);
                    self.write_or_block(&emission.bytes);
                }
            }
            egui::Event::Paste(text) => return self.handle_paste(text),
            // A terminal takes text, so a clipboard image becomes a private PNG
            // file and its path is pasted when the worker has written it.
            egui::Event::PasteImage(image) => {
                if self.keyboard.input_blocked {
                    *self.keyboard.input_blocked_triggered = true;
                } else {
                    self.terminal.reset_mirror_predictor();
                    let ctx = self.ui.ctx();
                    let destination = PasteDestination::Terminal(ctx.viewport_id());
                    self.keyboard
                        .clipboard_images
                        .persist(ctx, self.panel_id, image.clone(), destination);
                }
            }
            egui::Event::Copy => {
                if event.is_plain_ctrl_c_copy_command() {
                    if self.allows_terminal_bytes(&[3]) {
                        self.terminal.reset_mirror_predictor();
                        self.write_or_block(&[3]);
                    }
                } else if let Some(text) = take_selection_for_copy(self.terminal) {
                    self.keyboard.primary_selection.copy(&text);
                    self.ui.ctx().copy_text(text);
                }
            }
            egui::Event::Cut => {
                if let Some(text) = take_selection_for_copy(self.terminal) {
                    self.keyboard.primary_selection.copy(&text);
                    self.ui.ctx().copy_text(text);
                }
                self.terminal.reset_mirror_predictor();
                self.write_or_block(&[24]);
            }
            // A clipboard or scrollback chord belongs to the terminal window,
            // not to the program in the PTY. Every press, repeat and release of
            // such a chord is consumed here; a release alone would otherwise
            // reach the PTY as a modified key sequence.
            egui::Event::Key {
                key,
                physical_key,
                pressed,
                repeat,
                modifiers,
                ..
            } => {
                if let Some(command) = input::terminal_local_command(*key, *physical_key, *modifiers) {
                    if *pressed && !*repeat {
                        self.run_terminal_local_command(command);
                    }
                } else {
                    let emission = self.forwarder.on_key(event, self.mode);
                    if self.allows_terminal_bytes(&emission.bytes) {
                        self.record_predicted_key(*key, *pressed, *modifiers, &emission.bytes);
                        self.write_or_block(&emission.bytes);
                    }
                }
            }
            _ => {
                if let Some((functional_key, pressed, repeat, modifiers, extra_modifiers)) =
                    event.standalone_functional_key()
                {
                    let emission = self.forwarder.on_standalone_functional_key(
                        functional_key,
                        pressed,
                        repeat,
                        modifiers,
                        extra_modifiers,
                        self.mode,
                    );
                    if self.allows_terminal_bytes(&emission.bytes) {
                        if !emission.bytes.is_empty() && pressed && self.keyboard.predictive_echo_now.is_some() {
                            self.terminal.reset_mirror_predictor();
                        }
                        self.write_or_block(&emission.bytes);
                    }
                }
            }
        }
        false
    }

    fn handle_paste(&mut self, text: &str) -> bool {
        if self.keyboard.input_blocked {
            if !text.is_empty() {
                *self.keyboard.input_blocked_triggered = true;
            }
            return false;
        }
        if let Some(out) = self.keyboard.pasted_path_out.as_deref_mut()
            && let Some(candidates) = horizon_core::parse_pasted_paths(text)
        {
            self.terminal.reset_mirror_predictor();
            out.pasted = Some(PendingTerminalPathPaste {
                text: text.to_owned(),
                candidates,
            });
            return true;
        }
        self.terminal.clear_selection();
        self.terminal.reset_mirror_predictor();
        let bytes = input::paste_bytes(text, self.mode, true);
        if !bytes.is_empty() {
            self.terminal.write_terminal_input(&bytes);
            self.wrote_pty_input = true;
        }
        false
    }

    fn record_predicted_text(&mut self, text: &str, bytes: &[u8]) {
        if !bytes.is_empty()
            && !self.keyboard.input_blocked
            && let Some(now) = self.keyboard.predictive_echo_now
        {
            if bytes == text.as_bytes() {
                self.terminal.record_mirror_predicted_text(text, now);
            } else {
                self.terminal.reset_mirror_predictor();
            }
        }
    }

    fn record_predicted_key(&mut self, key: Key, pressed: bool, modifiers: egui::Modifiers, bytes: &[u8]) {
        if bytes.is_empty() || !pressed || self.keyboard.input_blocked {
            return;
        }
        let Some(now) = self.keyboard.predictive_echo_now else {
            return;
        };
        let no_mods = !modifiers.ctrl && !modifiers.alt && !modifiers.command;
        if key == Key::Backspace && no_mods && !modifiers.shift {
            self.terminal.record_mirror_predicted_backspace();
        } else if no_mods {
            record_predicted_bytes(self.terminal, bytes, now);
        } else {
            self.terminal.reset_mirror_predictor();
        }
    }

    fn allows_terminal_bytes(&self, bytes: &[u8]) -> bool {
        classify_interrupt_like_action(OutgoingPanelAction::TerminalBytes {
            bytes,
            card_or_overlay_open: self.card_or_overlay_open,
        })
        .is_none()
            || self.terminal_interrupt_allowed
    }

    fn write_or_block(&mut self, bytes: &[u8]) {
        let wrote = write_or_block(
            self.terminal,
            bytes,
            self.keyboard.input_blocked,
            self.keyboard.input_blocked_triggered,
        );
        if wrote && self.working_agent.is_some_and(|kind| stops_agent(kind, bytes)) {
            // This key stops the agent, so its messages wait for the person (CONV-355).
            self.terminal.message_queue().keep_all();
        }
        self.wrote_pty_input |= wrote;
    }

    /// Run a chord that the terminal window owns. Nothing here reaches the PTY.
    fn run_terminal_local_command(&mut self, command: input::TerminalLocalCommand) {
        match command {
            input::TerminalLocalCommand::Copy => {
                if let Some(text) = take_selection_for_copy(self.terminal) {
                    self.keyboard.primary_selection.copy(&text);
                    self.ui.ctx().copy_text(text);
                }
            }
            // The toolkit reads the desktop clipboard for this viewport, so the text
            // and the image arrive on the same events as the toolkit's own paste
            // chord. Applied clipboard images reach the terminal as a file path.
            input::TerminalLocalCommand::Paste => {
                if self.keyboard.input_blocked {
                    *self.keyboard.input_blocked_triggered = true;
                } else {
                    super::super::clipboard_paste::request(self.ui.ctx());
                }
            }
            input::TerminalLocalCommand::ScrollLines(lines) => {
                let _ = scroll_rows_optional_viewport(
                    self.terminal,
                    self.scroll_state.as_deref_mut(),
                    self.viewport.as_deref_mut(),
                    lines,
                );
            }
            input::TerminalLocalCommand::ScrollPage(pages) => {
                // The last line of the old page stays visible as the first line of
                // the new one, as it does in GNOME Terminal.
                let visible_rows = self
                    .viewport
                    .as_deref()
                    .map_or_else(|| self.terminal.rows(), |vp| vp.visible.rows);
                let lines_per_page = i32::from(visible_rows.saturating_sub(1)).max(1);
                let _ = scroll_rows_optional_viewport(
                    self.terminal,
                    self.scroll_state.as_deref_mut(),
                    self.viewport.as_deref_mut(),
                    lines_per_page.saturating_mul(pages),
                );
            }
            input::TerminalLocalCommand::ScrollToTop => {
                let history = self.terminal.history_size();
                let limit = self
                    .viewport
                    .as_deref()
                    .map_or(history, |vp| vp.vertical_scroll_limit(history));
                let _ = set_rows_optional_viewport(
                    self.terminal,
                    self.scroll_state.as_deref_mut(),
                    self.viewport.as_deref_mut(),
                    limit,
                    VerticalReattach::Never,
                );
            }
            input::TerminalLocalCommand::ScrollToBottom => {
                let _ = set_rows_optional_viewport(
                    self.terminal,
                    self.scroll_state.as_deref_mut(),
                    self.viewport.as_deref_mut(),
                    0,
                    VerticalReattach::OnBottomCommand,
                );
            }
            input::TerminalLocalCommand::JumpToInputLine { older } => {
                let step = if older {
                    horizon_core::LineMarkStep::Older
                } else {
                    horizon_core::LineMarkStep::Newer
                };
                match self.terminal.step_line_mark(step) {
                    Some(horizon_core::LineMarkJump::Line {
                        line_index,
                        total_lines,
                    }) => {
                        scroll_terminal_to_search_match(
                            self.terminal,
                            self.scroll_state.as_deref_mut(),
                            line_index,
                            total_lines,
                        );
                        if let (Some(vp), Some(state)) = (self.viewport.as_deref_mut(), self.scroll_state.as_deref()) {
                            *vp = vp.with_row0(state.row0());
                        }
                        if let Some(state) = self.scroll_state.as_deref_mut() {
                            state.input_marks_mut().arm_highlight(self.ui.ctx());
                        }
                    }
                    Some(horizon_core::LineMarkJump::Bottom) => {
                        let _ = set_rows_optional_viewport(
                            self.terminal,
                            self.scroll_state.as_deref_mut(),
                            self.viewport.as_deref_mut(),
                            0,
                            VerticalReattach::OnBottomCommand,
                        );
                        if let Some(state) = self.scroll_state.as_deref_mut() {
                            state.input_marks_mut().clear_highlight();
                        }
                    }
                    None => {}
                }
            }
        }
    }
}

fn record_predicted_bytes(terminal: &horizon_core::Terminal, bytes: &[u8], now: std::time::Instant) {
    if let Ok(text) = std::str::from_utf8(bytes)
        && !text.is_empty()
        && text.chars().all(|ch| !ch.is_control())
    {
        terminal.record_mirror_predicted_text(text, now);
    } else {
        terminal.reset_mirror_predictor();
    }
}

fn write_or_block(
    terminal: &mut horizon_core::Terminal,
    bytes: &[u8],
    input_blocked: bool,
    input_blocked_triggered: &mut bool,
) -> bool {
    if bytes.is_empty() {
        return false;
    }
    if input_blocked {
        *input_blocked_triggered = true;
        false
    } else {
        terminal.write_terminal_input(bytes);
        true
    }
}

/// The selected text, ending the selection either way so a drag over blank
/// cells does not stay highlighted after a copy that had nothing to copy.
fn take_selection_for_copy(terminal: &horizon_core::Terminal) -> Option<String> {
    let text = terminal.selection_to_string();
    terminal.clear_selection();
    text
}

fn disconnected_ssh_reconnect_requested(
    kind: PanelKind,
    ssh_status: Option<SshConnectionStatus>,
    events: &[TerminalInputEvent],
) -> bool {
    kind == PanelKind::Ssh
        && matches!(
            ssh_status,
            Some(SshConnectionStatus::Disconnected | SshConnectionStatus::Reconnecting)
        )
        && events.iter().any(|input_event| {
            matches!(
                &input_event.event,
                egui::Event::Key {
                    pressed: true,
                    repeat: false,
                    ..
                }
            ) && shortcut_event_matches(&input_event.event, SSH_RECONNECT_SHORTCUT)
        })
}

#[derive(Default)]
struct KeyboardInputForwarder {
    suppressed_text: VecDeque<String>,
    deferred_text_key: Option<DeferredTextKey>,
}

impl KeyboardInputForwarder {
    fn on_text(&mut self, text: &str, mode: TermMode) -> InputEmission {
        if let Some(mut deferred) = self.deferred_text_key.take() {
            if let Some(actual_text) = deferred.synthetic_text.as_deref() {
                if actual_text != text {
                    // Drop stale synthetic state if a later text event does not
                    // belong to the deferred key.
                    return InputEmission::raw_text(text);
                }
            } else {
                let emission = deferred.resolve_text(text, mode);
                if deferred.synthetic_text.is_some() {
                    self.deferred_text_key = Some(deferred);
                }
                return emission;
            }
        }

        if self.suppressed_text.front().is_some_and(|expected| expected == text) {
            self.suppressed_text.pop_front();
            return InputEmission::default();
        }

        InputEmission::raw_text(text)
    }

    fn on_standalone_functional_key(
        &mut self,
        functional_key: input::KittyFunctionalKey,
        pressed: bool,
        repeat: bool,
        modifiers: egui::Modifiers,
        extra_modifiers: input::ExtraModifiers,
        mode: TermMode,
    ) -> InputEmission {
        let context =
            input::KeyEventContext::new(pressed, repeat, modifiers, mode).with_extra_modifiers(extra_modifiers);
        let Some(translation) = input::translate_functional_key_event(functional_key, context) else {
            return InputEmission::default();
        };
        if let Some(text) = translation.suppress_text {
            self.suppressed_text.push_back(text);
        }
        InputEmission::pty(translation.bytes)
    }

    fn on_key(&mut self, input_event: &TerminalInputEvent, mode: TermMode) -> InputEmission {
        let egui::Event::Key {
            key,
            physical_key,
            pressed,
            repeat,
            modifiers,
            ..
        } = &input_event.event
        else {
            return InputEmission::default();
        };

        let extra_modifiers = input_event.extra_modifiers();
        let functional_key = input_event.functional_key();
        let key_identity =
            input::KeyIdentity::new(*key, *physical_key, input_event.key_without_modifiers_text.as_deref())
                .with_functional_key(functional_key);
        let context =
            input::KeyEventContext::new(*pressed, *repeat, *modifiers, mode).with_extra_modifiers(extra_modifiers);
        let mut emission = InputEmission::default();

        if let Some(deferred) = self.deferred_text_key.as_mut() {
            if let Some(actual_text) = deferred.synthetic_text.as_deref() {
                if !pressed && deferred.matches(*key, *physical_key) {
                    if let Some(translation) = input::translate_text_event(
                        input::KeyIdentity::new(*key, *physical_key, deferred.key_without_modifiers_text.as_deref())
                            .with_functional_key(deferred.functional_key),
                        actual_text,
                        input::KeyEventContext::new(false, *repeat, *modifiers, mode)
                            .with_extra_modifiers(extra_modifiers),
                    ) {
                        emission.bytes.extend_from_slice(&translation.bytes);
                    }
                    self.deferred_text_key = None;
                    return emission;
                }

                if !deferred.matches(*key, *physical_key) {
                    self.deferred_text_key = None;
                }
            } else if !pressed && deferred.matches(*key, *physical_key) {
                deferred.release_seen = true;
                deferred.release_translation = input::translate_key_event_with_physical(
                    key_identity,
                    input::KeyEventContext::new(false, *repeat, *modifiers, mode).with_extra_modifiers(extra_modifiers),
                );
                return emission;
            } else if !deferred.matches(*key, *physical_key) {
                emission.bytes.extend_from_slice(&deferred.flush_fallback());
                self.deferred_text_key = None;
            }
        }

        if let Some(translation) = input::translate_key_event_with_physical(key_identity, context) {
            if *pressed
                && translation.suppress_text.is_some()
                && (modifiers.alt
                    || mode.intersects(TermMode::KITTY_KEYBOARD_PROTOCOL)
                    || input::should_defer_textual_key(*key, *physical_key, *pressed, *modifiers, mode))
            {
                self.deferred_text_key = Some(DeferredTextKey::new(
                    *key,
                    *physical_key,
                    input_event.key_without_modifiers_text.as_deref(),
                    functional_key,
                    *modifiers,
                    extra_modifiers,
                    Some(translation),
                ));
                return emission;
            }

            if let Some(text) = translation.suppress_text {
                self.suppressed_text.push_back(text);
            }
            emission.bytes.extend_from_slice(&translation.bytes);
            return emission;
        }

        if input::should_defer_textual_key(*key, *physical_key, *pressed, *modifiers, mode) {
            self.deferred_text_key = Some(DeferredTextKey::new(
                *key,
                *physical_key,
                input_event.key_without_modifiers_text.as_deref(),
                functional_key,
                *modifiers,
                extra_modifiers,
                None,
            ));
        }

        emission
    }

    fn finish(&mut self) -> InputEmission {
        let Some(deferred) = self.deferred_text_key.take() else {
            return InputEmission::default();
        };

        if deferred.synthetic_text.is_some() {
            return InputEmission::default();
        }

        InputEmission::pty(deferred.flush_fallback())
    }
}

struct DeferredTextKey {
    key: Key,
    physical_key: Option<Key>,
    key_without_modifiers_text: Option<String>,
    functional_key: Option<input::KittyFunctionalKey>,
    modifiers: egui::Modifiers,
    extra_modifiers: input::ExtraModifiers,
    press_translation: Option<input::KeyTranslation>,
    release_translation: Option<input::KeyTranslation>,
    release_seen: bool,
    synthetic_text: Option<String>,
}

impl DeferredTextKey {
    fn new(
        key: Key,
        physical_key: Option<Key>,
        key_without_modifiers_text: Option<&str>,
        functional_key: Option<input::KittyFunctionalKey>,
        modifiers: egui::Modifiers,
        extra_modifiers: input::ExtraModifiers,
        press_translation: Option<input::KeyTranslation>,
    ) -> Self {
        Self {
            key,
            physical_key,
            key_without_modifiers_text: key_without_modifiers_text.map(ToOwned::to_owned),
            functional_key,
            modifiers,
            extra_modifiers,
            press_translation,
            release_translation: None,
            release_seen: false,
            synthetic_text: None,
        }
    }

    fn matches(&self, key: Key, physical_key: Option<Key>) -> bool {
        self.key == key && self.physical_key == physical_key
    }

    fn resolve_text(&mut self, text: &str, mode: TermMode) -> InputEmission {
        if self
            .press_translation
            .as_ref()
            .and_then(|translation| translation.suppress_text.as_deref())
            .is_some_and(|expected| expected == text)
        {
            return InputEmission::pty(self.flush_fallback());
        }

        if let Some(translation) = input::translate_text_event(
            input::KeyIdentity::new(self.key, self.physical_key, self.key_without_modifiers_text.as_deref())
                .with_functional_key(self.functional_key),
            text,
            input::KeyEventContext::new(true, false, self.modifiers, mode).with_extra_modifiers(self.extra_modifiers),
        ) {
            let mut bytes = translation.bytes;
            if self.release_seen
                && let Some(release) = input::translate_text_event(
                    input::KeyIdentity::new(self.key, self.physical_key, self.key_without_modifiers_text.as_deref())
                        .with_functional_key(self.functional_key),
                    text,
                    input::KeyEventContext::new(false, false, self.modifiers, mode)
                        .with_extra_modifiers(self.extra_modifiers),
                )
            {
                bytes.extend_from_slice(&release.bytes);
            } else {
                self.synthetic_text = Some(text.to_owned());
            }
            return InputEmission::pty(bytes);
        }

        InputEmission::raw_text(text)
    }

    fn flush_fallback(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        if let Some(translation) = self.press_translation.as_ref() {
            bytes.extend_from_slice(&translation.bytes);
        }
        if self.release_seen
            && let Some(translation) = self.release_translation.as_ref()
        {
            bytes.extend_from_slice(&translation.bytes);
        }
        bytes
    }
}

#[derive(Default)]
struct InputEmission {
    bytes: Vec<u8>,
    clears_selection: bool,
}

impl InputEmission {
    fn pty(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            clears_selection: false,
        }
    }

    fn raw_text(text: &str) -> Self {
        Self {
            bytes: text.as_bytes().to_vec(),
            clears_selection: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        KeyboardInputForwarder, TerminalInputEvent, disconnected_ssh_reconnect_requested, take_selection_for_copy,
    };
    use alacritty_terminal::term::TermMode;
    use egui::{Event, Key, Modifiers};
    use horizon_core::{PanelKind, SshConnectionStatus};

    #[test]
    fn remapped_function_key_emits_only_logical_unicode() {
        let events = [
            key_event(Key::F19, Some(Key::F19), Some("æ"), true, false, Modifiers::NONE),
            text_event("æ"),
            key_event(Key::F19, Some(Key::F19), Some("æ"), false, false, Modifiers::NONE),
        ];
        assert_eq!(forward_bytes(&events, TermMode::NONE), "æ".as_bytes());
        assert_eq!(forward_bytes(&events, TermMode::REPORT_ALL_KEYS_AS_ESC), b"\x1b[230u");
        assert_eq!(
            forward_bytes(&events, TermMode::REPORT_ALL_KEYS_AS_ESC | TermMode::REPORT_EVENT_TYPES),
            b"\x1b[230u\x1b[230;1:3u"
        );
    }

    #[test]
    fn genuine_function_key_retains_modified_and_kitty_sequences() {
        let events = [key_event(Key::F19, Some(Key::F19), None, true, false, Modifiers::CTRL)];
        assert_eq!(forward_bytes(&events, TermMode::NONE), b"\x1b[33;5~");
        assert_eq!(
            forward_bytes(&events, TermMode::REPORT_ALL_KEYS_AS_ESC),
            b"\x1b[57382;5u"
        );
    }

    #[test]
    fn disconnected_ssh_panels_request_reconnect_from_local_shortcut() {
        assert!(disconnected_ssh_reconnect_requested(
            PanelKind::Ssh,
            Some(SshConnectionStatus::Disconnected),
            &[key_event(
                Key::R,
                Some(Key::R),
                None,
                true,
                false,
                Modifiers::COMMAND | Modifiers::SHIFT,
            )],
        ));
    }

    #[test]
    fn connected_ssh_panels_ignore_local_reconnect_shortcut() {
        assert!(!disconnected_ssh_reconnect_requested(
            PanelKind::Ssh,
            Some(SshConnectionStatus::Connected),
            &[key_event(
                Key::R,
                Some(Key::R),
                None,
                true,
                false,
                Modifiers::COMMAND | Modifiers::SHIFT,
            )],
        ));
    }

    #[test]
    fn non_ssh_panels_ignore_local_reconnect_shortcut() {
        assert!(!disconnected_ssh_reconnect_requested(
            PanelKind::Shell,
            None,
            &[key_event(
                Key::R,
                Some(Key::R),
                None,
                true,
                false,
                Modifiers::COMMAND | Modifiers::SHIFT,
            )],
        ));
    }

    #[test]
    fn repeated_reconnect_shortcut_does_not_queue_another_restart() {
        assert!(!disconnected_ssh_reconnect_requested(
            PanelKind::Ssh,
            Some(SshConnectionStatus::Disconnected),
            &[key_event(
                Key::R,
                Some(Key::R),
                None,
                true,
                true,
                Modifiers::COMMAND | Modifiers::SHIFT,
            )],
        ));
    }

    #[test]
    fn altgr_text_after_release_stays_on_text_path_without_report_all_keys() {
        let events = vec![
            key_event(Key::Num2, Some(Key::Num2), Some("2"), true, false, Modifiers::ALT),
            key_event(Key::Num2, Some(Key::Num2), Some("2"), false, false, Modifiers::ALT),
            text_event("@"),
        ];

        let bytes = forward_bytes(
            &events,
            TermMode::DISAMBIGUATE_ESC_CODES | TermMode::REPORT_EVENT_TYPES | TermMode::REPORT_ALTERNATE_KEYS,
        );

        assert_eq!(bytes, b"@");
    }

    #[test]
    fn shifted_symbol_uses_text_reconciliation_without_forcing_kitty_sequences() {
        let events = vec![
            key_event(Key::Num2, Some(Key::Num2), Some("2"), true, false, Modifiers::SHIFT),
            text_event("@"),
            key_event(Key::Num2, Some(Key::Num2), Some("2"), false, false, Modifiers::SHIFT),
        ];

        let bytes = forward_bytes(
            &events,
            TermMode::DISAMBIGUATE_ESC_CODES | TermMode::REPORT_EVENT_TYPES | TermMode::REPORT_ALTERNATE_KEYS,
        );

        assert_eq!(bytes, b"@");
    }

    #[test]
    fn plain_space_stays_on_text_path_in_kitty_basic_mode() {
        let events = vec![
            key_event(Key::Space, Some(Key::Space), Some(" "), true, false, Modifiers::NONE),
            text_event(" "),
            key_event(Key::Space, Some(Key::Space), Some(" "), false, false, Modifiers::NONE),
        ];

        let bytes = forward_bytes(
            &events,
            TermMode::DISAMBIGUATE_ESC_CODES | TermMode::REPORT_EVENT_TYPES | TermMode::REPORT_ALTERNATE_KEYS,
        );

        assert_eq!(bytes, b" ");
    }

    #[test]
    fn repeated_spaces_do_not_get_dropped_in_kitty_basic_mode() {
        let events = vec![
            key_event(Key::Space, Some(Key::Space), Some(" "), true, false, Modifiers::NONE),
            text_event(" "),
            key_event(Key::Space, Some(Key::Space), Some(" "), false, false, Modifiers::NONE),
            key_event(Key::Space, Some(Key::Space), Some(" "), true, false, Modifiers::NONE),
            text_event(" "),
            key_event(Key::Space, Some(Key::Space), Some(" "), false, false, Modifiers::NONE),
        ];

        let bytes = forward_bytes(
            &events,
            TermMode::DISAMBIGUATE_ESC_CODES | TermMode::REPORT_EVENT_TYPES | TermMode::REPORT_ALTERNATE_KEYS,
        );

        assert_eq!(bytes, b"  ");
    }

    #[test]
    fn shifted_space_stays_on_text_path_in_kitty_basic_mode() {
        let events = vec![
            key_event(Key::Space, Some(Key::Space), Some(" "), true, false, Modifiers::SHIFT),
            text_event(" "),
            key_event(Key::Space, Some(Key::Space), Some(" "), false, false, Modifiers::SHIFT),
        ];

        let bytes = forward_bytes(
            &events,
            TermMode::DISAMBIGUATE_ESC_CODES | TermMode::REPORT_EVENT_TYPES | TermMode::REPORT_ALTERNATE_KEYS,
        );

        assert_eq!(bytes, b" ");
    }

    /// Regression: on some Linux setups, `AltGr` is NOT reported as
    /// `modifiers.alt` by winit. The key event must not leak the base
    /// key ("2") ahead of the later text event ("@"), even when kitty
    /// keyboard mode is active.
    #[test]
    fn altgr_without_alt_modifier_in_kitty_mode_does_not_leak_base_key() {
        let events = vec![
            key_event(Key::Num2, Some(Key::Num2), Some("2"), true, false, Modifiers::NONE),
            text_event("@"),
            key_event(Key::Num2, Some(Key::Num2), Some("2"), false, false, Modifiers::NONE),
        ];

        let bytes = forward_bytes(
            &events,
            TermMode::DISAMBIGUATE_ESC_CODES | TermMode::REPORT_EVENT_TYPES | TermMode::REPORT_ALTERNATE_KEYS,
        );

        assert_eq!(bytes, b"@");
    }

    /// Same scenario as above but in non-kitty mode: the text event
    /// should pass through as raw "@" with no preceding "2".
    #[test]
    fn altgr_without_alt_modifier_in_legacy_mode_emits_only_text() {
        let events = vec![
            key_event(Key::Num2, Some(Key::Num2), Some("2"), true, false, Modifiers::NONE),
            text_event("@"),
            key_event(Key::Num2, Some(Key::Num2), Some("2"), false, false, Modifiers::NONE),
        ];

        let bytes = forward_bytes(&events, TermMode::NONE);

        assert_eq!(bytes, b"@");
    }

    #[test]
    fn shifted_international_key_stays_on_text_path_without_report_all_keys() {
        let events = vec![
            key_event(
                Key::OpenBracket,
                Some(Key::OpenBracket),
                Some("å"),
                true,
                false,
                Modifiers::SHIFT,
            ),
            text_event("Å"),
            key_event(
                Key::OpenBracket,
                Some(Key::OpenBracket),
                Some("å"),
                false,
                false,
                Modifiers::SHIFT,
            ),
        ];

        let bytes = forward_bytes(
            &events,
            TermMode::DISAMBIGUATE_ESC_CODES | TermMode::REPORT_EVENT_TYPES | TermMode::REPORT_ALTERNATE_KEYS,
        );

        assert_eq!(bytes, "Å".as_bytes());
    }

    #[test]
    fn report_all_keys_keeps_printable_text_on_kitty_sequence_path() {
        let events = vec![
            key_event(
                Key::OpenBracket,
                Some(Key::OpenBracket),
                Some("å"),
                true,
                false,
                Modifiers::SHIFT,
            ),
            text_event("Å"),
            key_event(
                Key::OpenBracket,
                Some(Key::OpenBracket),
                Some("å"),
                false,
                false,
                Modifiers::SHIFT,
            ),
        ];

        let bytes = forward_bytes(
            &events,
            TermMode::DISAMBIGUATE_ESC_CODES
                | TermMode::REPORT_EVENT_TYPES
                | TermMode::REPORT_ALTERNATE_KEYS
                | TermMode::REPORT_ALL_KEYS_AS_ESC,
        );

        assert_eq!(bytes, b"\x1b[229:197:91;2u\x1b[229:197:91;2:3u");
    }

    #[test]
    fn legacy_c0_key_events_are_forwarded_in_legacy_mode() {
        let cases: [(&str, TerminalInputEvent, &[u8]); 6] = [
            (
                "shift enter",
                key_event(Key::Enter, Some(Key::Enter), None, true, false, Modifiers::SHIFT),
                b"\r",
            ),
            (
                "alt escape",
                key_event(Key::Escape, Some(Key::Escape), None, true, false, Modifiers::ALT),
                b"\x1b\x1b",
            ),
            (
                "ctrl backspace",
                key_event(Key::Backspace, Some(Key::Backspace), None, true, false, Modifiers::CTRL),
                b"\x08",
            ),
            (
                "alt backspace",
                key_event(Key::Backspace, Some(Key::Backspace), None, true, false, Modifiers::ALT),
                b"\x1b\x7f",
            ),
            (
                "ctrl shift tab",
                key_event(
                    Key::Tab,
                    Some(Key::Tab),
                    None,
                    true,
                    false,
                    Modifiers::CTRL | Modifiers::SHIFT,
                ),
                b"\x1b[Z",
            ),
            (
                "alt shift tab",
                key_event(
                    Key::Tab,
                    Some(Key::Tab),
                    None,
                    true,
                    false,
                    Modifiers::ALT | Modifiers::SHIFT,
                ),
                b"\x1b\x1b[Z",
            ),
        ];

        for (name, event, expected) in cases {
            let bytes = forward_bytes(&[event], TermMode::NONE);
            assert_eq!(bytes, expected, "{name}");
        }
    }

    fn snapshot_panel(replay: &str) -> (horizon_core::Panel, tempfile::TempDir) {
        let transcript_root = tempfile::tempdir().expect("transcript tempdir");
        std::fs::write(transcript_root.path().join("copy-panel.bin"), replay).expect("write transcript");
        let panel = horizon_core::Panel::spawn(
            horizon_core::PanelId(1),
            horizon_core::WorkspaceId(1),
            horizon_core::PanelOptions {
                kind: PanelKind::Ssh,
                rows: 8,
                cols: 25,
                local_id: Some("copy-panel".to_string()),
                transcript_root: Some(transcript_root.path().to_path_buf()),
                restore_as_disconnected_snapshot: true,
                ..horizon_core::PanelOptions::default()
            },
        )
        .expect("spawn disconnected snapshot");
        (panel, transcript_root)
    }

    #[test]
    fn copying_selected_text_returns_it_and_ends_the_selection() {
        let (panel, _transcript_root) = snapshot_panel("copy me");
        let terminal = panel.terminal().expect("terminal");
        terminal.start_selection(
            horizon_core::SelectionType::Simple,
            0,
            0,
            horizon_core::TerminalSide::Left,
        );
        terminal.update_selection(0, 6, horizon_core::TerminalSide::Right);

        assert_eq!(take_selection_for_copy(terminal).as_deref(), Some("copy me"));
        assert!(!terminal.has_selection());
    }

    #[test]
    fn copying_a_blank_selection_copies_nothing_and_ends_the_selection() {
        let (panel, _transcript_root) = snapshot_panel("copy me");
        let terminal = panel.terminal().expect("terminal");
        terminal.start_selection(
            horizon_core::SelectionType::Simple,
            5,
            0,
            horizon_core::TerminalSide::Left,
        );
        terminal.update_selection(5, 12, horizon_core::TerminalSide::Right);
        assert!(terminal.has_selection());

        assert_eq!(take_selection_for_copy(terminal), None);
        assert!(!terminal.has_selection());
    }

    fn forward_bytes(events: &[TerminalInputEvent], mode: TermMode) -> Vec<u8> {
        let mut forwarder = KeyboardInputForwarder::default();
        let mut bytes = Vec::new();

        for event in events {
            let emission = match &event.event {
                Event::Text(text) | Event::Ime(egui::ImeEvent::Commit(text)) => forwarder.on_text(text, mode),
                Event::Key { .. } => forwarder.on_key(event, mode),
                _ => continue,
            };
            bytes.extend_from_slice(&emission.bytes);
        }

        bytes.extend_from_slice(&forwarder.finish().bytes);
        bytes
    }

    fn key_event(
        key: Key,
        physical_key: Option<Key>,
        key_without_modifiers_text: Option<&str>,
        pressed: bool,
        repeat: bool,
        modifiers: Modifiers,
    ) -> TerminalInputEvent {
        TerminalInputEvent {
            event: Event::Key {
                key,
                physical_key,
                pressed,
                repeat,
                modifiers,
            },
            key_without_modifiers_text: key_without_modifiers_text.map(ToOwned::to_owned),
            observed_key: None,
        }
    }

    fn text_event(text: &str) -> TerminalInputEvent {
        TerminalInputEvent {
            event: Event::Text(text.to_owned()),
            key_without_modifiers_text: None,
            observed_key: None,
        }
    }

    #[test]
    fn non_ascii_utf8_text_and_ime_commits_forward_unchanged_in_mirror_mode() {
        let mirror_mode = TermMode::SHOW_CURSOR | TermMode::LINE_WRAP;
        let events = [
            text_event("æøå "),
            text_event("ÆØÅ "),
            key_event(Key::I, Some(Key::I), Some("i"), true, false, Modifiers::ALT),
            text_event("→"),
            key_event(Key::I, Some(Key::I), Some("i"), false, false, Modifiers::ALT),
            text_event(" "),
            TerminalInputEvent {
                event: Event::Ime(egui::ImeEvent::Commit("日本語".to_owned())),
                key_without_modifiers_text: None,
                observed_key: None,
            },
            text_event(" "),
            TerminalInputEvent {
                event: Event::Ime(egui::ImeEvent::Commit("한글".to_owned())),
                key_without_modifiers_text: None,
                observed_key: None,
            },
        ];

        assert_eq!(forward_bytes(&events, mirror_mode), "æøå ÆØÅ → 日本語 한글".as_bytes());
    }

    #[test]
    fn blocked_terminal_input_stops_text_and_paste_while_keeping_scrollback_commands() {
        use std::sync::{Arc, Mutex};

        use super::{Panel, PanelKind, PrimarySelection, TerminalKeyboardContext, handle_terminal_keyboard_input};
        use crate::clipboard_image::ClipboardImages;
        use crate::test_egui::DiscardTextures;
        use horizon_core::sync::{SyncLineLogBatch, SyncPanelMirrorState};
        use horizon_core::{PanelContent, PanelId, Terminal, WorkspaceId};

        let sent = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));
        let sent_sink = Arc::clone(&sent);
        let (term, handle) = Terminal::spawn_synced_mirror(5, 40, 1_000);
        handle.set_input_sink(Some(Arc::new(
            move |bytes: &[u8], _: horizon_core::sync::MirrorInputKind| {
                sent_sink.lock().expect("sent lock").push(bytes.to_vec());
            },
        )));
        let mut state = SyncPanelMirrorState::new("home", "p1");
        let lines: Vec<String> = (1..=30).map(|idx| format!("line-{idx:02}")).collect();
        let _ = state.apply_line_log_batch(&SyncLineLogBatch {
            node_id: "home".to_owned(),
            panel_id: "p1".to_owned(),
            epoch: 1,
            base_line_no: 0,
            start_line_no: 0,
            lines,
        });
        assert!(handle.apply_mirror_state(&state));
        let mut panel = Panel::from_content(
            PanelId(9),
            WorkspaceId(1),
            PanelKind::Shell,
            PanelContent::Terminal(term),
        );

        let ctx = egui::Context::default();
        let primary_selection = PrimarySelection::default();
        let clipboard_images = ClipboardImages::new();
        let events = [
            text_event("ls"),
            TerminalInputEvent {
                event: Event::Paste("echo hi".to_owned()),
                key_without_modifiers_text: None,
                observed_key: None,
            },
            key_event(Key::PageUp, Some(Key::PageUp), None, true, false, Modifiers::SHIFT),
        ];

        let mut blocked_triggered = false;
        let _ = ctx
            .run_ui(egui::RawInput::default(), |ui| {
                let mut reconnect_requested = false;
                let mut keyboard = TerminalKeyboardContext {
                    keyboard_events: &events,
                    primary_selection: &primary_selection,
                    clipboard_images: &clipboard_images,
                    local_ssh_reconnect_enabled: false,
                    reconnect_requested: &mut reconnect_requested,
                    input_blocked: true,
                    input_blocked_triggered: &mut blocked_triggered,
                    predictive_echo_now: None,
                    pasted_path_out: None,
                };
                handle_terminal_keyboard_input(
                    ui,
                    egui::Id::unique("blocked-mirror"),
                    &mut panel,
                    &mut keyboard,
                    None,
                    None,
                );
            })
            .discard_textures();

        assert!(
            blocked_triggered,
            "typing or pasting into a blocked mirror must flag the notice"
        );
        assert!(
            sent.lock().expect("sent lock").is_empty(),
            "blocked mirror must not forward raw terminal bytes"
        );
        assert!(
            panel.terminal().expect("mirror terminal").scrollback() > 0,
            "Shift+PageUp scrollback must still work when terminal input is blocked"
        );
    }

    #[test]
    fn remote_event_paste_captures_path_candidate_and_defers_trailing_keys() {
        use std::sync::{Arc, Mutex};

        use super::{Panel, PanelKind, PrimarySelection, TerminalKeyboardContext, handle_terminal_keyboard_input};
        use crate::clipboard_image::ClipboardImages;
        use crate::terminal_widget::PastedPathOut;
        use crate::test_egui::DiscardTextures as _;
        use horizon_core::{PanelContent, PanelId, Terminal, WorkspaceId};

        let sent = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));
        let sent_sink = Arc::clone(&sent);
        let (term, handle) = Terminal::spawn_synced_mirror(24, 80, 100);
        handle.set_input_sink(Some(Arc::new(
            move |bytes: &[u8], _: horizon_core::sync::MirrorInputKind| {
                sent_sink.lock().expect("sent lock").push(bytes.to_vec());
            },
        )));
        let mut panel = Panel::from_content(
            PanelId(2),
            WorkspaceId(1),
            PanelKind::Shell,
            PanelContent::Terminal(term),
        );

        let ctx = egui::Context::default();
        let primary_selection = PrimarySelection::default();
        let clipboard_images = ClipboardImages::new();
        let events = [
            TerminalInputEvent {
                event: Event::Paste("/tmp/shot.png".to_owned()),
                key_without_modifiers_text: None,
                observed_key: None,
            },
            key_event(Key::Enter, Some(Key::Enter), None, true, false, Modifiers::NONE),
        ];

        let mut out = PastedPathOut::default();
        let _ = ctx
            .run_ui(egui::RawInput::default(), |ui| {
                let mut reconnect_requested = false;
                let mut blocked_triggered = false;
                let mut keyboard = TerminalKeyboardContext {
                    keyboard_events: &events,
                    primary_selection: &primary_selection,
                    clipboard_images: &clipboard_images,
                    local_ssh_reconnect_enabled: false,
                    reconnect_requested: &mut reconnect_requested,
                    input_blocked: false,
                    input_blocked_triggered: &mut blocked_triggered,
                    predictive_echo_now: None,
                    pasted_path_out: Some(&mut out),
                };
                handle_terminal_keyboard_input(
                    ui,
                    egui::Id::unique("remote-paste"),
                    &mut panel,
                    &mut keyboard,
                    None,
                    None,
                );
            })
            .discard_textures();

        let captured = out.pasted.expect("candidate captured");
        assert_eq!(captured.text, "/tmp/shot.png");
        assert_eq!(captured.candidates.len(), 1);
        assert_eq!(out.deferred_events.len(), 1, "trailing Enter must be deferred");
        assert!(
            sent.lock().expect("sent lock").is_empty(),
            "neither the path nor trailing Enter may reach the PTY before the file check"
        );
    }

    #[test]
    fn sync_terminal_view_paste_and_enter_forward_as_direct_terminal_input() {
        use std::sync::{Arc, Mutex};

        use super::{Panel, PanelKind, PrimarySelection, TerminalKeyboardContext, handle_terminal_keyboard_input};
        use crate::clipboard_image::ClipboardImages;
        use crate::test_egui::DiscardTextures as _;
        use horizon_core::sync::MirrorInputKind;
        use horizon_core::{PanelContent, PanelId, Terminal, WorkspaceId};

        let sent = Arc::new(Mutex::new(Vec::<(Vec<u8>, MirrorInputKind)>::new()));
        let sent_sink = Arc::clone(&sent);
        let (term, handle) = Terminal::spawn_synced_mirror(24, 80, 100);
        handle.set_input_sink(Some(Arc::new(move |bytes: &[u8], kind: MirrorInputKind| {
            sent_sink.lock().expect("sent lock").push((bytes.to_vec(), kind));
        })));
        let mut panel = Panel::from_content(
            PanelId(3),
            WorkspaceId(1),
            PanelKind::Shell,
            PanelContent::Terminal(term),
        );

        let ctx = egui::Context::default();
        let primary_selection = PrimarySelection::default();
        let clipboard_images = ClipboardImages::new();
        let events = [
            TerminalInputEvent {
                event: Event::Paste("code#state".to_owned()),
                key_without_modifiers_text: None,
                observed_key: None,
            },
            key_event(Key::Enter, Some(Key::Enter), None, true, false, Modifiers::NONE),
        ];
        let _ = ctx
            .run_ui(egui::RawInput::default(), |ui| {
                let mut reconnect_requested = false;
                let mut blocked_triggered = false;
                let mut keyboard = TerminalKeyboardContext {
                    keyboard_events: &events,
                    primary_selection: &primary_selection,
                    clipboard_images: &clipboard_images,
                    local_ssh_reconnect_enabled: false,
                    reconnect_requested: &mut reconnect_requested,
                    input_blocked: false,
                    input_blocked_triggered: &mut blocked_triggered,
                    predictive_echo_now: None,
                    pasted_path_out: None,
                };
                handle_terminal_keyboard_input(
                    ui,
                    egui::Id::unique("terminal-view-paste"),
                    &mut panel,
                    &mut keyboard,
                    None,
                    None,
                );
            })
            .discard_textures();

        let sent = sent.lock().expect("sent lock");
        let bytes: Vec<u8> = sent.iter().flat_map(|(bytes, _)| bytes.iter().copied()).collect();
        assert!(
            bytes.windows(10).any(|w| w == b"code#state"),
            "the paste reaches the home: {bytes:?}"
        );
        assert_eq!(bytes.last(), Some(&b'\r'), "Enter follows the paste");
        assert!(
            sent.iter().all(|(_, kind)| *kind == MirrorInputKind::DirectTerminal),
            "Terminal-view input must not get the composer paste guard on the home"
        );
    }
}
