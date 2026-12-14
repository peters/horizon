//! The toolbar's Menu control holding Quick Nav, Sessions, Remote Hosts, and Settings.
use egui::{Align2, CursorIcon, FontId, Popup, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};

use horizon_core::{ShortcutBinding, ShortcutKey, ShortcutModifiers};

use crate::app::HorizonApp;
#[cfg(target_os = "linux")]
use crate::app::root_chrome::ROOT_TOOLBAR_CAST_WIDTH;
use crate::app::root_chrome::{ROOT_TOOLBAR_BUTTON_HEIGHT, ROOT_TOOLBAR_MENU_WIDTH, ToolbarAction};
use crate::app::session_pickup::{MENU_DETAIL, MENU_TITLE};
use crate::app::sidebar::rich_menu;
use crate::app::util;
use crate::theme;

// Preserve a previous key-up and a second tap even in the same frame.
enum MenuEscape {
    Waiting,
    Held,
    Released,
}

impl MenuEscape {
    fn keep(&mut self, event: &egui::Event) -> bool {
        let egui::Event::Key {
            key: egui::Key::Escape,
            pressed,
            ..
        } = event
        else {
            return true;
        };
        match (&*self, *pressed) {
            (Self::Waiting, false) | (Self::Released, _) => return true,
            (_, true) => *self = Self::Held,
            (Self::Held, false) => *self = Self::Released,
        }
        false
    }
}

struct MenuEntry {
    /// A caption that starts a new group above this row.
    group: Option<&'static str>,
    title: &'static str,
    detail: &'static str,
    action: ToolbarAction,
}

const MENU: &[MenuEntry] = &[
    MenuEntry {
        group: Some("Go to"),
        title: "Quick Nav",
        detail: "Jump to any workspace, panel or command",
        action: ToolbarAction::QuickNav,
    },
    MenuEntry {
        group: None,
        title: "Sessions",
        detail: "Switch between saved boards",
        action: ToolbarAction::Sessions,
    },
    MenuEntry {
        group: None,
        title: MENU_TITLE,
        detail: MENU_DETAIL,
        action: ToolbarAction::RecentSessions,
    },
    MenuEntry {
        group: None,
        title: "Remote Hosts",
        detail: "Open a terminal or desktop on another machine",
        action: ToolbarAction::RemoteHosts,
    },
    MenuEntry {
        group: Some("Horizon"),
        title: "Settings",
        detail: "Theme, shortcuts, agents and features",
        action: ToolbarAction::Settings,
    },
    MenuEntry {
        group: None,
        title: "Quit Horizon",
        detail: "End running programs and exit Horizon",
        action: ToolbarAction::Quit,
    },
];

impl HorizonApp {
    /// Casts the whole Horizon window, every workspace and panel as it appears on screen, to
    /// an Apple TV.
    #[cfg(target_os = "linux")]
    pub(super) fn render_toolbar_cast(&mut self, ui: &mut Ui) {
        let on = self.application_cast_highlighted();
        let (rect, button) = ui.allocate_exact_size(
            Vec2::new(ROOT_TOOLBAR_CAST_WIDTH, ROOT_TOOLBAR_BUTTON_HEIGHT),
            Sense::click(),
        );
        let button = button.on_hover_cursor(CursorIcon::PointingHand);
        button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Cast the whole window"));
        paint_framed_button(ui.painter(), rect, &button, on, |painter, ink| {
            let icon = Rect::from_center_size(rect.center(), Vec2::splat(16.0));
            crate::app::casting::paint_cast_icon(painter, icon, ink);
        });
        let button = button.on_hover_text(
            "Cast the whole Horizon window, with every workspace and panel on screen, to your Apple TV. A click opens the Cast picker, and a click during the cast stops it. Shift-click or right-click opens the picker also during the cast.",
        );
        let chooser = ui.input(|input| input.modifiers.shift) || button.secondary_clicked();
        if button.clicked() || button.secondary_clicked() {
            self.toggle_application_cast(rect, ui.ctx(), chooser);
        }
    }

    /// One menu for everything that used to be its own toolbar button.
    pub(super) fn render_toolbar_menu(&mut self, ui: &mut Ui) {
        let (rect, button) = ui.allocate_exact_size(
            Vec2::new(ROOT_TOOLBAR_MENU_WIDTH, ROOT_TOOLBAR_BUTTON_HEIGHT),
            Sense::click(),
        );
        let button = button.on_hover_cursor(CursorIcon::PointingHand);
        button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Menu"));
        paint_menu_button(ui.painter(), rect, &button);
        let popup = Popup::menu(&button).kind(egui::PopupKind::Tooltip);
        let popup_layer = egui::LayerId::new(egui::Order::Tooltip, popup.get_id());
        let mut chosen = None;
        let shown = popup.show(|ui| {
            ui.set_width(400.0);
            ui.spacing_mut().item_spacing.y = 2.0;
            for (index, entry) in MENU.iter().enumerate() {
                if let Some(group) = entry.group {
                    if index > 0 {
                        rich_menu::divider(ui);
                    }
                    rich_menu::caption(ui, group);
                }
                let shortcut = self.toolbar_shortcut(entry.action);
                let row = rich_menu::row(ui, entry.title, entry.detail, shortcut.as_deref(), true);
                if row.clicked() {
                    chosen = Some(entry.action);
                    ui.close();
                }
            }
        });
        if shown.is_some() {
            if ui.input(|input| input.key_pressed(egui::Key::Escape)) {
                self.consume_menu_escape(ui.ctx());
            }
            button
                .ctx
                .memory_mut(|memory| memory.areas_mut().set_sublayer(button.layer_id, popup_layer));
        }
        if let Some(action) = chosen {
            self.perform_toolbar_action(ui.ctx(), action);
        }
    }

    fn consume_menu_escape(&mut self, ctx: &egui::Context) {
        let mut tap = MenuEscape::Waiting;
        ctx.input_mut(|input| input.events.retain(|event| tap.keep(event)));
        if matches!(tap, MenuEscape::Held) {
            self.hold_navigation_key(ShortcutBinding::new(ShortcutModifiers::NONE, ShortcutKey::Escape));
        }
        // The canvas already copied this frame's keys for the terminal.
        let mut copied_tap = MenuEscape::Waiting;
        self.terminal_keyboard_events
            .retain(|entry| copied_tap.keep(&entry.event));
    }

    fn toolbar_shortcut(&self, action: ToolbarAction) -> Option<String> {
        let label = util::primary_shortcut_label();
        let shortcuts = &self.shortcuts;
        let text = match action {
            ToolbarAction::QuickNav => shortcuts.command_palette.display_label(label),
            ToolbarAction::RemoteHosts => shortcuts.open_remote_hosts.display_label(label),
            ToolbarAction::Sessions => shortcuts.toggle_sessions.display_label(label),
            ToolbarAction::Settings => shortcuts.toggle_settings.display_label(label),
            ToolbarAction::RecentSessions | ToolbarAction::Quit => String::new(),
        };
        (!text.is_empty()).then_some(text)
    }
}

/// Paints the Menu button: a framed pill with three lines and the word Menu.
fn paint_menu_button(painter: &egui::Painter, rect: Rect, button: &egui::Response) {
    paint_framed_button(painter, rect, button, false, |painter, ink| {
        paint_lines(painter, Pos2::new(rect.min.x + 18.0, rect.center().y), ink);
        painter.text(
            Pos2::new(rect.min.x + 32.0, rect.center().y),
            Align2::LEFT_CENTER,
            "Menu",
            FontId::proportional(12.0),
            ink,
        );
    });
}

fn paint_framed_button(
    painter: &egui::Painter,
    rect: Rect,
    button: &egui::Response,
    on: bool,
    content: impl FnOnce(&egui::Painter, egui::Color32),
) {
    let fill = if on {
        theme::alpha(theme::ACCENT(), 40)
    } else if button.hovered() || button.has_focus() {
        theme::blend(theme::PANEL_BG_ALT(), theme::FG(), 0.08)
    } else {
        theme::PANEL_BG_ALT()
    };
    painter.rect_filled(rect, 10, fill);
    painter.rect_stroke(
        rect,
        10,
        Stroke::new(
            1.0,
            if on {
                theme::alpha(theme::ACCENT(), 210)
            } else {
                theme::alpha(theme::BORDER_SUBTLE(), 210)
            },
        ),
        StrokeKind::Inside,
    );
    content(painter, if on { theme::ACCENT() } else { theme::FG_SOFT() });
    if button.has_focus() {
        painter.rect_stroke(rect.expand(2.0), 12, Stroke::new(2.0, theme::FG()), StrokeKind::Outside);
    }
}

fn paint_lines(painter: &egui::Painter, center: Pos2, color: egui::Color32) {
    for offset in [-4.0, 0.0, 4.0] {
        painter.line_segment(
            [
                Pos2::new(center.x - 5.5, center.y + offset),
                Pos2::new(center.x + 5.5, center.y + offset),
            ],
            Stroke::new(1.4, color),
        );
    }
}

#[cfg(test)]
mod tests;
