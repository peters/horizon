//! Clone step view inside the New workspace picker modal card.
//!
//! Renders the clone step UI and delegates background I/O to [`CloneDriver`].

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui::{
    Align, Button, Color32, Context, CornerRadius, Id, Key, Layout, Margin, Order, Rect, Sense, Stroke, StrokeKind,
    UiBuilder, Vec2,
};
use horizon_core::repo_clone::CloneSource;
use horizon_core::repo_clone::flow::{
    CloneEffect, CloneStep, CloneStepEvent, ConfirmAction, DestinationCheckState, can_retry_clone_error,
    clone_error_line, confirm_action_label, default_clone_destination, destination_reason, progress_label, step_title,
};

use crate::theme;

use super::chrome::{INPUT_HEIGHT, WORKSPACE_PICKER_WIDTH, keyboard_hint, paint_picker_card, picker_layout};
use super::clone_step_driver::CloneDriver;
use super::modal::PickerModalState;

const CLONE_POLL_REPAINT: Duration = Duration::from_millis(250);

/// Outcome of one frame or event in the clone step.
pub(super) enum CloneStepOutcome {
    Stay,
    BackToList,
    ClosePicker,
    OpenWorkspace(PathBuf),
}

/// Owns the [`CloneStep`] state machine and delegates destination checks and
/// clone execution to [`CloneDriver`].
pub(super) struct CloneStepController {
    step: CloneStep,
    destination_input: String,
    destination_edited: bool,
    focus_destination: bool,
    driver: CloneDriver,
}

impl CloneStepController {
    pub(super) fn start(
        source: CloneSource,
        last_clone_root: Option<&Path>,
        suggested_root: &Path,
        repaint_ctx: Option<Context>,
        #[cfg(test)] suppress_effects_for_test: bool,
        #[cfg(test)] git_program_for_test: Option<PathBuf>,
    ) -> Self {
        let (step, initial_effect) = CloneStep::start_confirm_for_root(source, last_clone_root, suggested_root);
        let destination_input = match &step {
            CloneStep::Confirm { destination, .. } => destination.to_string_lossy().into_owned(),
            _ => String::new(),
        };
        let mut driver = CloneDriver::new_local(
            repaint_ctx,
            #[cfg(test)]
            suppress_effects_for_test,
            #[cfg(test)]
            git_program_for_test,
        );
        driver.run_effect(initial_effect, false, Instant::now());
        Self {
            step,
            destination_input,
            destination_edited: false,
            focus_destination: true,
            driver,
        }
    }

    #[cfg(test)]
    pub(super) fn step(&self) -> &CloneStep {
        &self.step
    }

    pub(super) fn update_suggested_root_if_unedited(&mut self, last_clone_root: Option<&Path>, suggested_root: &Path) {
        if self.destination_edited {
            return;
        }
        let CloneStep::Confirm {
            source, destination, ..
        } = &self.step
        else {
            return;
        };
        let new_dest = default_clone_destination(source, last_clone_root, suggested_root);
        if &new_dest == destination {
            return;
        }
        self.destination_input = new_dest.to_string_lossy().into_owned();
        if let Some(effect) = self.step.handle(CloneStepEvent::EditDestination(new_dest)) {
            self.driver.run_effect(effect, false, Instant::now());
        }
    }

    pub(super) fn cancel_job(&mut self) {
        self.driver.cancel_local_only();
    }

    /// Cancels a running clone and waits at most `timeout` for its cleanup.
    /// Returns `false` when the cleanup did not finish in that time.
    pub(super) fn cancel_job_and_wait(&mut self, timeout: Duration) -> bool {
        self.driver.cancel_local_and_wait(timeout)
    }

    pub(super) fn show(&mut self, ctx: &Context, modal: &PickerModalState) -> CloneStepOutcome {
        self.driver.set_repaint_ctx_if_none(ctx);

        let now = Instant::now();
        let poll_outcome = self.poll_driver(ctx, now);
        if !matches!(poll_outcome, CloneStepOutcome::Stay) {
            return poll_outcome;
        }

        let layout = picker_layout(ctx.input(egui::InputState::viewport_rect), WORKSPACE_PICKER_WIDTH);
        if modal.show_backdrop(ctx, layout.screen, "dir_picker") {
            self.cancel_job();
            return CloneStepOutcome::ClosePicker;
        }

        let mut outcome = CloneStepOutcome::Stay;
        egui::Area::new(Id::unique(("dir_picker", "modal")))
            .fixed_pos(layout.card.min)
            .constrain(true)
            .order(Order::Debug)
            .show(ctx, |ui| {
                paint_picker_card(ui, layout.card);
                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(layout.inner)
                        .layout(Layout::top_down(Align::Min)),
                    |ui| {
                        outcome = self.render_contents(ui, layout.inner.width(), now);
                    },
                );
            });

        if matches!(outcome, CloneStepOutcome::Stay) && matches!(self.step, CloneStep::Cloning { .. }) {
            ctx.request_repaint_after(CLONE_POLL_REPAINT);
        }

        outcome
    }

    #[cfg(test)]
    pub(super) fn push_event_for_test(&mut self, event: CloneStepEvent) -> CloneStepOutcome {
        self.apply_event(event, false, Instant::now())
    }

    fn poll_driver(&mut self, ctx: &Context, now: Instant) -> CloneStepOutcome {
        let events = self.driver.poll(ctx, now);
        for event in events {
            let outcome = self.apply_event(event, false, now);
            if !matches!(outcome, CloneStepOutcome::Stay) {
                return outcome;
            }
        }
        CloneStepOutcome::Stay
    }

    fn apply_event(&mut self, event: CloneStepEvent, debounce_check: bool, now: Instant) -> CloneStepOutcome {
        if let Some(effect) = self.step.handle(event) {
            if let CloneEffect::OpenWorkspace(path) = effect {
                self.cancel_job();
                return CloneStepOutcome::OpenWorkspace(path);
            }
            self.driver.run_effect(effect, debounce_check, now);
        }
        if matches!(self.step, CloneStep::Cancelled { .. }) {
            self.cancel_job();
            return CloneStepOutcome::BackToList;
        }
        CloneStepOutcome::Stay
    }

    fn render_contents(&mut self, ui: &mut egui::Ui, width: f32, now: Instant) -> CloneStepOutcome {
        let title = step_title(&self.step);
        ui.label(egui::RichText::new(title).color(theme::FG()).size(15.0).strong());
        ui.add_space(4.0);

        let source_owner_repo = self.step.source().owner_repo();
        let source_host = self.step.source().host.clone();
        ui.label(
            egui::RichText::new(format!("{source_owner_repo}  ({source_host})"))
                .color(theme::FG_DIM())
                .size(12.0),
        );
        ui.add_space(16.0);

        match &self.step {
            CloneStep::Confirm { .. } => self.render_confirm(ui, width, now),
            CloneStep::Cloning { .. } => self.render_cloning(ui, width, now),
            CloneStep::Failed { .. } => self.render_failed(ui, now),
            CloneStep::Done { path, .. } => CloneStepOutcome::OpenWorkspace(path.clone()),
            CloneStep::Cancelled { .. } => CloneStepOutcome::BackToList,
        }
    }

    fn render_confirm(&mut self, ui: &mut egui::Ui, width: f32, now: Instant) -> CloneStepOutcome {
        let (confirm_action, reason, reason_color) = match &self.step {
            CloneStep::Confirm {
                source,
                destination_state,
                ..
            } => {
                let action = self.step.confirm_action();
                let reason = destination_reason(source, destination_state);
                let color = reason_text_color(destination_state, action);
                (action, reason, color)
            }
            _ => return CloneStepOutcome::Stay,
        };

        ui.label(
            egui::RichText::new("Destination folder")
                .color(theme::FG_SOFT())
                .size(12.0),
        );
        ui.add_space(6.0);

        if self.render_destination_input(ui, width) {
            self.destination_edited = true;
            let parsed = self.driver.parse_destination_input(&self.destination_input);
            let outcome = self.apply_event(CloneStepEvent::EditDestination(parsed), true, now);
            if !matches!(outcome, CloneStepOutcome::Stay) {
                return outcome;
            }
        }

        ui.add_space(10.0);
        if let Some(reason_text) = reason {
            ui.label(egui::RichText::new(reason_text).color(reason_color).size(12.0));
        } else {
            ui.add_space(16.0);
        }

        let (escape, enter) = ui
            .ctx()
            .input(|input| (input.key_pressed(Key::Escape), input.key_pressed(Key::Enter)));
        if escape {
            return self.apply_event(CloneStepEvent::Cancel, false, now);
        }

        let primary_label = confirm_action.map_or("Clone", confirm_action_label);
        let mut back_clicked = false;
        let mut primary_clicked = false;
        let mut back_focused = false;

        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            ui.horizontal(|ui| {
                keyboard_hint(ui, "↵", primary_label.to_lowercase().as_str());
                keyboard_hint(ui, "tab", "focus");
                keyboard_hint(ui, "esc", "back");

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let primary_btn = ui.add_enabled(
                        confirm_action.is_some(),
                        styled_primary_button(primary_label, confirm_action.is_some()),
                    );
                    if primary_btn.clicked() {
                        primary_clicked = true;
                    }
                    ui.add_space(8.0);
                    let back_btn = ui.add(styled_secondary_button("Back"));
                    back_focused = back_btn.has_focus();
                    if back_btn.clicked() {
                        back_clicked = true;
                    }
                });
            });
        });

        if back_clicked {
            return self.apply_event(CloneStepEvent::Cancel, false, now);
        }
        if primary_clicked || (enter && !back_focused && confirm_action.is_some()) {
            return self.apply_event(CloneStepEvent::Confirm, false, now);
        }
        CloneStepOutcome::Stay
    }

    fn render_destination_input(&mut self, ui: &mut egui::Ui, width: f32) -> bool {
        let input_rect = Rect::from_min_size(ui.cursor().min, Vec2::new(width, INPUT_HEIGHT));
        ui.painter()
            .rect_filled(input_rect, CornerRadius::same(12), theme::BG_ELEVATED());
        ui.painter().rect_stroke(
            input_rect,
            CornerRadius::same(12),
            Stroke::new(1.0_f32, theme::alpha(theme::ACCENT(), 70)),
            StrokeKind::Inside,
        );

        let text_rect = input_rect.shrink2(Vec2::new(14.0, 6.0));
        let mut child = ui.new_child(
            UiBuilder::new()
                .max_rect(text_rect)
                .layout(Layout::left_to_right(Align::Center)),
        );
        let input_id = Id::unique(("dir_picker", "clone_destination"));
        let edit_response = child.add(
            egui::TextEdit::singleline(&mut self.destination_input)
                .id(input_id)
                .font(egui::FontId::monospace(13.0))
                .text_color(theme::FG())
                .frame(egui::Frame::NONE)
                .desired_width(text_rect.width())
                .margin(Margin::ZERO),
        );
        if self.focus_destination {
            if edit_response.has_focus() {
                self.focus_destination = false;
            } else {
                edit_response.request_focus();
            }
        }
        ui.allocate_space(Vec2::new(width, INPUT_HEIGHT));
        edit_response.changed()
    }

    fn render_cloning(&mut self, ui: &mut egui::Ui, width: f32, now: Instant) -> CloneStepOutcome {
        let (destination_display, progress, stalled) = match &self.step {
            CloneStep::Cloning {
                destination,
                progress,
                stalled,
                ..
            } => (self.driver.abbreviate_path(destination), *progress, *stalled),
            _ => return CloneStepOutcome::Stay,
        };

        ui.label(
            egui::RichText::new(destination_display)
                .monospace()
                .color(theme::FG_SOFT())
                .size(12.0),
        );
        ui.add_space(16.0);

        let label = progress_label(progress, stalled);
        ui.label(egui::RichText::new(label).color(theme::FG()).size(13.0));
        ui.add_space(10.0);

        if let Some(percent) = progress.and_then(|update| update.percent) {
            paint_progress_bar(ui, width, f32::from(percent.min(100)) / 100.0);
        }

        let escape = ui.ctx().input(|input| input.key_pressed(Key::Escape));
        if escape {
            return self.apply_event(CloneStepEvent::Cancel, false, now);
        }

        let mut cancel_clicked = false;
        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            ui.horizontal(|ui| {
                keyboard_hint(ui, "esc", "cancel");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(styled_secondary_button("Cancel")).clicked() {
                        cancel_clicked = true;
                    }
                });
            });
        });

        if cancel_clicked {
            return self.apply_event(CloneStepEvent::Cancel, false, now);
        }
        CloneStepOutcome::Stay
    }

    fn render_failed(&mut self, ui: &mut egui::Ui, now: Instant) -> CloneStepOutcome {
        let (destination_display, error_line, allow_retry) = match &self.step {
            CloneStep::Failed {
                destination,
                error,
                can_retry,
                ..
            } => (
                self.driver.abbreviate_path(destination),
                clone_error_line(error),
                *can_retry && can_retry_clone_error(error),
            ),
            _ => return CloneStepOutcome::Stay,
        };

        ui.label(
            egui::RichText::new(destination_display)
                .monospace()
                .color(theme::FG_DIM())
                .size(12.0),
        );
        ui.add_space(12.0);
        ui.label(egui::RichText::new(error_line).color(theme::PALETTE_RED()).size(13.0));

        let (escape, enter) = ui
            .ctx()
            .input(|input| (input.key_pressed(Key::Escape), input.key_pressed(Key::Enter)));
        if escape {
            self.focus_destination = true;
            return self.apply_event(CloneStepEvent::BackToConfirm, false, now);
        }

        let mut back_clicked = false;
        let mut retry_clicked = false;
        let mut back_focused = false;
        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            ui.horizontal(|ui| {
                if allow_retry {
                    keyboard_hint(ui, "↵", "retry");
                }
                keyboard_hint(ui, "esc", "back");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if allow_retry && ui.add(styled_primary_button("Retry", true)).clicked() {
                        retry_clicked = true;
                    }
                    if allow_retry {
                        ui.add_space(8.0);
                    }
                    let back_btn = ui.add(styled_secondary_button("Back"));
                    back_focused = back_btn.has_focus();
                    if back_btn.clicked() {
                        back_clicked = true;
                    }
                });
            });
        });

        if back_clicked {
            self.focus_destination = true;
            return self.apply_event(CloneStepEvent::BackToConfirm, false, now);
        }
        if retry_clicked || (enter && !back_focused && allow_retry) {
            return self.apply_event(CloneStepEvent::Retry, false, now);
        }
        CloneStepOutcome::Stay
    }
}

impl Drop for CloneStepController {
    fn drop(&mut self) {
        self.driver.cancel_local_only();
    }
}

fn reason_text_color(state: &DestinationCheckState, action: Option<ConfirmAction>) -> Color32 {
    match state {
        DestinationCheckState::Checking | DestinationCheckState::AwaitingSuggestion => theme::FG_DIM(),
        DestinationCheckState::Checked(_) if action.is_some() => theme::FG_SOFT(),
        DestinationCheckState::Checked(_)
        | DestinationCheckState::ExistingOtherRepo
        | DestinationCheckState::Invalid(_)
        | DestinationCheckState::Error(_) => theme::PALETTE_RED(),
    }
}

fn paint_progress_bar(ui: &mut egui::Ui, width: f32, fraction: f32) {
    let bar_rect = ui.allocate_space(Vec2::new(width, 6.0)).1;
    let painter = ui.painter_at(bar_rect);
    painter.rect_filled(bar_rect, CornerRadius::same(3), theme::BG_ELEVATED());
    let fill_width = (bar_rect.width() * fraction.clamp(0.0, 1.0)).max(0.0);
    if fill_width > 0.0 {
        let fill_rect = Rect::from_min_size(bar_rect.min, Vec2::new(fill_width, bar_rect.height()));
        painter.rect_filled(fill_rect, CornerRadius::same(3), theme::ACCENT());
    }
}

fn styled_primary_button(label: &str, enabled: bool) -> Button<'_> {
    let fill = if enabled {
        theme::ACCENT()
    } else {
        theme::alpha(theme::PANEL_BG_ALT(), 140)
    };
    let text_color = if enabled { theme::BG() } else { theme::FG_DIM() };
    Button::new(egui::RichText::new(label).size(12.5).color(text_color).strong())
        .fill(fill)
        .corner_radius(CornerRadius::same(8))
        .min_size(Vec2::new(72.0, 30.0))
        .sense(Sense::CLICK)
}

fn styled_secondary_button(label: &str) -> Button<'_> {
    Button::new(egui::RichText::new(label).size(12.5).color(theme::FG_SOFT()))
        .fill(theme::BG_ELEVATED())
        .stroke(Stroke::new(1.0_f32, theme::BORDER_SUBTLE()))
        .corner_radius(CornerRadius::same(8))
        .min_size(Vec2::new(64.0, 30.0))
        .sense(Sense::CLICK)
}
