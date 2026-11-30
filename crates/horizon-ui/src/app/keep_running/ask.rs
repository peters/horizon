//! Over-window confirmation modals for closing Horizon, `Quit Horizon`, and
//! closing all panels in a workspace.

use egui::{Context, Key, RichText};

use crate::theme;

use super::super::util::{ask_modal, chrome_button, danger_button, primary_button};
use super::{CloseAnswer, HorizonApp};

const CLOSE_HEADING: &str = "Close Horizon?";
const KEEP_RUNNING: &str = "Keep running in the background";
const KEEP_RUNNING_HELP: &str = "Start Horizon again to show the window. Menu, Quit Horizon ends it.";
const END_AND_QUIT: &str = "End them and quit";
const REMEMBER: &str = "Remember this choice";
const QUIT: &str = "Quit";
const CANCEL: &str = "Cancel";

#[derive(Clone, Copy)]
enum ButtonLook {
    Primary,
    Danger,
    Plain,
}

fn action_button(ui: &mut egui::Ui, label: &str, look: ButtonLook) -> bool {
    let button = match look {
        ButtonLook::Primary => primary_button(label),
        ButtonLook::Danger => danger_button(label),
        ButtonLook::Plain => chrome_button(label),
    };
    ui.add(button).clicked()
}

fn action_row<T: Copy>(ui: &mut egui::Ui, entries: &[(&str, ButtonLook, T)]) -> Option<T> {
    let mut pressed = None;
    for (label, look, value) in entries {
        if action_button(ui, label, *look) {
            pressed = Some(*value);
        }
    }
    pressed
}

impl HorizonApp {
    /// Renders the close or `Quit Horizon` confirmation modal above the root
    /// toolbar, sidebar, and workspace toolbars.
    pub(in crate::app) fn show_close_ask(&mut self, ctx: &Context) {
        let Some(ask) = self.keep_running.ask.as_ref() else {
            return;
        };
        let (running, from_menu) = (ask.running, ask.from_menu);
        let mut remember = ask.remember;
        let can_hide = self.can_hide_main_window();
        let mut answer = None;
        let id = egui::Id::unique("close_horizon_ask");
        let shown = ask_modal(id).show(ctx, |ui| {
            ui.set_max_width(430.0);
            let heading = if from_menu {
                running.quit_question()
            } else {
                CLOSE_HEADING.to_owned()
            };
            ui.label(RichText::new(heading).size(13.0).color(theme::FG()));
            ui.add_space(6.0);
            if let Some(line) = running.programs_line() {
                ui.label(RichText::new(line).size(12.5).color(theme::FG()));
            }
            ui.add_space(10.0);
            if from_menu || !can_hide {
                // Enter never destroys running programs.
                let end = if from_menu { QUIT } else { END_AND_QUIT };
                ui.horizontal(|ui| {
                    answer = action_row(
                        ui,
                        &[
                            (end, ButtonLook::Danger, CloseAnswer::Quit),
                            (CANCEL, ButtonLook::Plain, CloseAnswer::Cancel),
                        ],
                    );
                });
                return;
            }
            if action_button(ui, KEEP_RUNNING, ButtonLook::Primary) {
                answer = Some(CloseAnswer::KeepRunning);
            }
            ui.label(RichText::new(KEEP_RUNNING_HELP).size(11.5).color(theme::FG_SOFT()));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if let Some(pressed) = action_row(
                    ui,
                    &[
                        (END_AND_QUIT, ButtonLook::Danger, CloseAnswer::Quit),
                        (CANCEL, ButtonLook::Plain, CloseAnswer::Cancel),
                    ],
                ) {
                    answer = Some(pressed);
                }
            });
            // Enter takes the primary non-destructive action.
            if ui.input(|input| input.key_pressed(Key::Enter)) {
                answer.get_or_insert(CloseAnswer::KeepRunning);
            }
            ui.add_space(4.0);
            ui.checkbox(&mut remember, RichText::new(REMEMBER).size(12.0).color(theme::FG()));
        });
        if let Some(ask) = self.keep_running.ask.as_mut() {
            ask.remember = remember;
        }
        if let Some(answer) = answer.or_else(|| shown.should_close().then_some(CloseAnswer::Cancel)) {
            self.answer_close_ask(ctx, answer);
        }
    }

    /// Renders the over-window confirmation modal when closing all panels in a
    /// workspace from the sidebar workspace menu.
    pub(in crate::app) fn show_close_workspace_panels_ask(&mut self, ctx: &Context) {
        if self.keep_running.ask.is_some() {
            return;
        }
        let Some(workspace_id) = self.pending_close_workspace_panels else {
            return;
        };
        let Some((name, count)) = self
            .board
            .workspace(workspace_id)
            .filter(|workspace| !workspace.panels.is_empty())
            .map(|workspace| (workspace.name.clone(), workspace.panels.len()))
        else {
            self.pending_close_workspace_panels = None;
            return;
        };
        let mut confirm = None;
        let id = egui::Id::unique("close_workspace_panels_ask");
        let shown = ask_modal(id).show(ctx, |ui| {
            ui.set_max_width(400.0);
            let heading = match count {
                1 => format!("Close 1 panel in {name}?"),
                count => format!("Close {count} panels in {name}?"),
            };
            ui.label(RichText::new(heading).size(13.0).color(theme::FG()));
            ui.add_space(6.0);
            ui.label(
                RichText::new("Running programs in this workspace will end.")
                    .size(12.5)
                    .color(theme::FG_SOFT()),
            );
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                // Enter never destroys panels.
                confirm = action_row(
                    ui,
                    &[
                        ("Close all panels", ButtonLook::Danger, true),
                        (CANCEL, ButtonLook::Plain, false),
                    ],
                );
            });
        });
        if let Some(close_all) = confirm.or_else(|| shown.should_close().then_some(false)) {
            self.pending_close_workspace_panels = None;
            if close_all {
                self.close_workspace_panels(workspace_id);
            }
        }
    }
}
