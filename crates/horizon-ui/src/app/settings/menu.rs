use egui::{
    Align, Color32, CornerRadius, Frame, Id, Layout, Margin, Painter, Pos2, Rect, RichText, Role, ScrollArea, Sense,
    Stroke, StrokeKind, Ui, Vec2, WidgetInfo,
};

use super::{scope, widgets};
use crate::theme;

pub(super) const WIDE_MENU_WIDTH: f32 = 248.0;
pub(super) const WIDE_FORM_MIN_WIDTH: f32 = 760.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SettingsTab {
    General,
    Workspaces,
    Shortcuts,
    Agents,
    Presets,
    Secrets,
    RemoteBrowsers,
    RemoteDevices,
    RemoteDesktop,
    Developer,
    Advanced,
    HomeAgents,
    HomeStreaming,
    HomeBrowserRoutes,
    HomeSecrets,
    HomeConnections,
}

#[derive(Clone, Copy)]
pub(super) struct SectionMeta {
    pub(super) tab: SettingsTab,
    pub(super) group: Option<&'static str>,
    pub(super) label: &'static str,
    pub(super) lead: &'static str,
    pub(super) keywords: &'static str,
}

pub(super) const SECTIONS: &[SectionMeta] = &[
    SectionMeta {
        tab: SettingsTab::General,
        group: Some("APP"),
        label: "General",
        lead: "Appearance, the window and notifications.",
        keywords: "appearance theme auto dark light system desktop notifications notification agent needs done off \
                   window size width height position launch start maximized maximised startup when the is closed \
                   close ask keep horizon running quit",
    },
    SectionMeta {
        tab: SettingsTab::Workspaces,
        group: None,
        label: "Workspaces",
        lead: "How workspaces, the sidebar and the minimap behave.",
        keywords: "organize workspaces on session load tidy startup layout accordion sidebar minimap map overlay \
                   size dimensions canvas",
    },
    SectionMeta {
        tab: SettingsTab::Shortcuts,
        group: None,
        label: "Shortcuts",
        lead: "Key bindings use modifier+key syntax, for example Ctrl+Shift+K.",
        keywords: "keyboard shortcuts keys key bindings global view built in not editable command palette new terminal \
                   focus fit workspace next agent that needs you remote hosts sessions toggle sidebar hud minimap \
                   tidy workspaces settings reset zoom in out fullscreen panel exit window search \
                   terminals copy selection paste reconnect ssh",
    },
    SectionMeta {
        tab: SettingsTab::Agents,
        group: Some("PANELS"),
        label: "Agents",
        lead: "How agent programs run and what Horizon watches.",
        keywords: "local agents keep agent programs running when horizon restarts restart panels after an update holder \
                   conversation view for agent panels remote machines watch tmux sessions",
    },
    SectionMeta {
        tab: SettingsTab::Presets,
        group: None,
        label: "Presets",
        lead: "Templates for new panels in the command palette.",
        keywords: "panel presets templates new preset name alias kind resume fresh last session shell ssh host vnc \
                   address device browser claude codex delete command palette",
    },
    SectionMeta {
        tab: SettingsTab::Secrets,
        group: None,
        label: "Secrets",
        lead: "Named values that local agent panels receive.",
        keywords: "named secrets add a secret secret value token key environment store replace delete no value on this \
                   computer local agent panels",
    },
    SectionMeta {
        tab: SettingsTab::RemoteBrowsers,
        group: Some("REMOTE"),
        label: "Browsers",
        lead: "Providers, credentials and capacity for remote browser sessions.",
        keywords: "remote browsers providers provider credential credentials stores os credential store session-only \
                   session only values clear all shared provider usage allocations reconcile portable profile export \
                   import browser network routes add route proxy socks5 bound unbound",
    },
    SectionMeta {
        tab: SettingsTab::RemoteDesktop,
        group: None,
        label: "Remote Desktop",
        lead: "Connect directly to this computer from a phone or tablet. No home is required.",
        keywords: "remote desktop share screen pair qr code control phone tablet tailscale access stop sharing",
    },
    SectionMeta {
        tab: SettingsTab::RemoteDevices,
        group: None,
        label: "Devices",
        lead: "Your Apple TVs are remembered here, ready for the next cast.",
        keywords: "remote devices paired devices apple tv cast pairing forget pairing refresh saved pairing",
    },
    SectionMeta {
        tab: SettingsTab::Developer,
        group: Some("MORE"),
        label: "Developer",
        lead: "Simulate slow or unstable network links without changing saved settings.",
        keywords: "developer simulate network link latency jitter loss satellite mobile blackout away sync",
    },
    SectionMeta {
        tab: SettingsTab::Advanced,
        group: None,
        label: "Advanced",
        lead: "The config as text, and reset.",
        keywords: "yaml config file text reset all settings to defaults",
    },
];

pub(super) const HOME_SECTIONS: &[SectionMeta] = &[
    SectionMeta {
        tab: SettingsTab::HomeConnections,
        group: None,
        label: "Connections",
        lead: "Choose how this home can test websites and apps.",
        keywords: "home hub accounts test tests credentials devices iphone android ios browserstack automate app keyring access",
    },
    SectionMeta {
        tab: SettingsTab::HomeBrowserRoutes,
        group: None,
        label: "Browser routes",
        lead: "Send browser panels on this home through a named proxy.",
        keywords: "home hub browser routes route proxy socks5 http https add delete network panel",
    },
    SectionMeta {
        tab: SettingsTab::HomeAgents,
        group: None,
        label: "Agents",
        lead: "How agents run on this home.",
        keywords: "home hub agent restart update keep running remote tmux machines",
    },
    SectionMeta {
        tab: SettingsTab::HomeStreaming,
        group: None,
        label: "Device streaming",
        lead: "Picture format and frame rate for mirrored devices.",
        keywords: "home hub video streaming device fps codec jpeg h264 frame rate",
    },
    SectionMeta {
        tab: SettingsTab::HomeSecrets,
        group: None,
        label: "Secrets",
        lead: "Environment variables for new agent panels on this home.",
        keywords: "home hub named secrets key add token value replace remove environment",
    },
];

impl SettingsTab {
    pub(super) const fn on_home(self) -> bool {
        matches!(
            self,
            Self::HomeAgents
                | Self::HomeSecrets
                | Self::HomeStreaming
                | Self::HomeBrowserRoutes
                | Self::HomeConnections
        )
    }

    fn counterpart(self) -> Self {
        match self {
            Self::HomeSecrets => Self::Secrets,
            Self::HomeConnections | Self::HomeBrowserRoutes => Self::RemoteBrowsers,
            Self::RemoteBrowsers => Self::HomeConnections,
            Self::HomeAgents => Self::Agents,
            Self::Secrets => Self::HomeSecrets,
            Self::Agents => Self::HomeAgents,
            _ if self.on_home() => Self::General,
            _ => Self::HomeAgents,
        }
    }

    #[must_use]
    pub(super) fn meta(self) -> &'static SectionMeta {
        for section in SECTIONS.iter().chain(HOME_SECTIONS) {
            if section.tab == self {
                return section;
            }
        }
        &SECTIONS[0]
    }

    #[cfg(test)]
    #[must_use]
    pub(super) fn label(self) -> &'static str {
        self.meta().label
    }

    #[cfg(test)]
    pub(super) const ALL: &[Self] = &[
        Self::General,
        Self::Workspaces,
        Self::Shortcuts,
        Self::Agents,
        Self::Presets,
        Self::Secrets,
        Self::RemoteBrowsers,
        Self::RemoteDesktop,
        Self::RemoteDevices,
        Self::Developer,
        Self::Advanced,
    ];
}

/// Returns whether the panel content width uses the wide side-menu shell.
#[must_use]
pub(super) fn uses_wide_form(panel_content_width: f32) -> bool {
    panel_content_width >= WIDE_FORM_MIN_WIDTH
}

/// Pure, zero-allocation search predicate over section label and keywords.
#[must_use]
pub(super) fn section_matches_query(section: &SectionMeta, query: &str, conversation_view_enabled: bool) -> bool {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return true;
    }
    let extra_keywords = if conversation_view_enabled {
        match section.tab {
            SettingsTab::Shortcuts => "toggle conversation view",
            SettingsTab::Agents => "wide terminal width columns scaled show why strip",
            _ => "",
        }
    } else {
        ""
    };
    trimmed.split_whitespace().all(|term| {
        contains_ascii_case_insensitive(section.label, term)
            || contains_ascii_case_insensitive(section.keywords, term)
            || contains_ascii_case_insensitive(extra_keywords, term)
    })
}

fn contains_ascii_case_insensitive(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.len() > h.len() {
        return false;
    }
    h.windows(n.len()).any(|window| window.eq_ignore_ascii_case(n))
}

/// Render the wide 248 pt side navigation column. Returns the newly chosen tab, if any.
pub(super) fn render_side_menu(
    ui: &mut Ui,
    active: SettingsTab,
    query: &mut String,
    shortcut_label: &str,
    height: f32,
    home: Option<&str>,
    conversation_view_enabled: bool,
) -> Option<SettingsTab> {
    let mut picked = None;
    let menu_rect = Rect::from_min_size(ui.cursor().min, Vec2::new(WIDE_MENU_WIDTH, height));

    ui.allocate_ui_with_layout(
        Vec2::new(WIDE_MENU_WIDTH, height),
        Layout::top_down(Align::LEFT),
        |ui| {
            ui.set_min_size(Vec2::new(WIDE_MENU_WIDTH, height));
            ui.set_max_size(Vec2::new(WIDE_MENU_WIDTH, height));

            ui.painter()
                .rect_filled(menu_rect, CornerRadius::ZERO, theme::BG_ELEVATED());
            ui.painter().line_segment(
                [
                    Pos2::new(menu_rect.max.x - 0.5, menu_rect.min.y),
                    Pos2::new(menu_rect.max.x - 0.5, menu_rect.max.y),
                ],
                Stroke::new(1.0, theme::BORDER_SUBTLE()),
            );

            Frame::NONE.inner_margin(Margin::symmetric(12, 20)).show(ui, |ui| {
                ui.set_width((WIDE_MENU_WIDTH - 24.0).max(1.0));
                render_menu_title_row(ui, shortcut_label);
                ui.add_space(16.0);
                let _ = widgets::search_field(ui, query, Id::unique("settings_nav_search"));
                ui.add_space(16.0);

                let searching = !query.trim().is_empty();
                let mut any_match = false;
                ScrollArea::vertical()
                    .id_salt("settings_side_menu_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        for (remote, sections) in [(false, SECTIONS), (true, HOME_SECTIONS)] {
                            if remote && home.is_none() {
                                continue;
                            }
                            let mut heading = true;
                            for section in sections {
                                if !section_matches_query(section, query, conversation_view_enabled) {
                                    continue;
                                }
                                if heading && let Some(name) = home {
                                    scope::heading(ui, remote, name);
                                    heading = false;
                                }
                                if home.is_none()
                                    && !searching
                                    && let Some(group) = section.group
                                {
                                    Frame::NONE
                                        .inner_margin(Margin {
                                            left: 10,
                                            right: 10,
                                            top: 12,
                                            bottom: 4,
                                        })
                                        .show(ui, |ui| {
                                            ui.label(
                                                RichText::new(group)
                                                    .size(11.0)
                                                    .color(theme::FG_SOFT())
                                                    .strong()
                                                    .extra_letter_spacing(0.6),
                                            );
                                        });
                                }
                                any_match = true;
                                if render_side_nav_item(ui, section, active == section.tab) {
                                    picked = Some(section.tab);
                                }
                            }
                        }

                        if !any_match {
                            Frame::NONE.inner_margin(Margin::symmetric(10, 6)).show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new("No setting matches that search.")
                                            .size(12.5)
                                            .color(theme::FG_SOFT()),
                                    )
                                    .wrap(),
                                );
                            });
                        }
                    });
            });
        },
    );

    picked
}

/// Render the narrow-form header (title row, search input, horizontal scrollable chip bar).
pub(super) fn render_narrow_header(
    ui: &mut Ui,
    active: SettingsTab,
    query: &mut String,
    shortcut_label: &str,
    home: Option<&str>,
    conversation_view_enabled: bool,
) -> Option<SettingsTab> {
    let mut picked = None;
    let width = ui.available_width().max(1.0);

    let frame_resp = Frame::NONE
        .fill(theme::BG_ELEVATED())
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_min_width((width - 24.0).max(1.0));
            render_menu_title_row(ui, shortcut_label);
            ui.add_space(10.0);
            let _ = widgets::search_field(ui, query, Id::unique("settings_nav_search"));
            ui.add_space(10.0);

            if let Some(name) = home {
                if scope::switch(ui, active.on_home(), name) {
                    picked = Some(active.counterpart());
                }
                ui.add_space(8.0);
            }
            let mut any_match = false;
            ScrollArea::horizontal()
                .id_salt("settings_narrow_nav_scroll")
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        for section in if active.on_home() { HOME_SECTIONS } else { SECTIONS } {
                            if !section_matches_query(section, query, conversation_view_enabled) {
                                continue;
                            }
                            any_match = true;
                            if render_narrow_nav_chip(ui, section, active == section.tab) {
                                picked = Some(section.tab);
                            }
                        }
                    });
                });

            if !any_match {
                ui.add_space(4.0);
                ui.add(
                    egui::Label::new(
                        RichText::new("No setting matches that search.")
                            .size(12.5)
                            .color(theme::FG_SOFT()),
                    )
                    .wrap(),
                );
            }
        });

    let rect = frame_resp.response.rect;
    ui.painter().line_segment(
        [
            Pos2::new(rect.min.x, rect.max.y - 0.5),
            Pos2::new(rect.max.x, rect.max.y - 0.5),
        ],
        Stroke::new(1.0, theme::BORDER_SUBTLE()),
    );

    picked
}

fn render_menu_title_row(ui: &mut Ui, shortcut_label: &str) {
    Frame::NONE.inner_margin(Margin::symmetric(10, 0)).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Settings").size(15.0).color(theme::FG()).strong());
            if !shortcut_label.is_empty() {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(shortcut_label)
                            .size(11.0)
                            .color(theme::FG_SOFT())
                            .monospace(),
                    );
                });
            }
        });
    });
}

fn render_side_nav_item(ui: &mut Ui, section: &SectionMeta, selected: bool) -> bool {
    let width = ui.available_width().max(1.0);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 36.0), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Tab, true, selected, section.label));

    if ui.is_rect_visible(rect) {
        let hovered = response.hovered();
        let accent = scope::accent(section.tab.on_home());
        let fill = if selected {
            theme::alpha(accent, 27)
        } else if hovered {
            theme::PANEL_BG_ALT()
        } else {
            Color32::TRANSPARENT
        };
        let stroke = Stroke::NONE;
        let label_color = if selected {
            accent
        } else if hovered {
            theme::FG()
        } else {
            theme::FG_SOFT()
        };
        let icon_color = if selected {
            accent
        } else if hovered {
            theme::FG()
        } else {
            theme::FG_SOFT()
        };

        let painter = ui.painter();
        painter.rect(rect, CornerRadius::same(8), fill, stroke, StrokeKind::Inside);

        let icon_rect = Rect::from_min_size(Pos2::new(rect.min.x + 10.0, rect.center().y - 8.0), Vec2::splat(16.0));
        if selected {
            painter.rect_filled(
                Rect::from_center_size(Pos2::new(rect.left() + 1.5, rect.center().y), Vec2::new(3.0, 22.0)),
                CornerRadius::same(2),
                accent,
            );
        }
        paint_section_icon(painter, icon_rect, section.tab, icon_color);

        let mut text = RichText::new(section.label).size(13.0).color(label_color);
        if selected {
            text = text.strong();
        }
        let text_rect = Rect::from_min_max(
            Pos2::new(icon_rect.max.x + 10.0, rect.min.y),
            Pos2::new(rect.max.x - 10.0, rect.max.y),
        );
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(text_rect)
                .layout(Layout::left_to_right(Align::Center)),
        );
        child.add(egui::Label::new(text).selectable(false).truncate());

        if response.has_focus() {
            ui.painter().rect_stroke(
                rect.expand(1.0),
                CornerRadius::same(9),
                Stroke::new(2.0, theme::ACCENT()),
                StrokeKind::Outside,
            );
        }
    }

    response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

fn render_narrow_nav_chip(ui: &mut Ui, section: &SectionMeta, selected: bool) -> bool {
    let (fill, stroke, label_color) = if selected {
        (
            theme::PANEL_BG_ALT(),
            Stroke::new(1.0, theme::BORDER_SUBTLE()),
            theme::FG(),
        )
    } else {
        (Color32::TRANSPARENT, Stroke::NONE, theme::FG_SOFT())
    };
    let mut text = RichText::new(section.label).size(12.5).color(label_color);
    if selected {
        text = text.strong();
    }
    let button = egui::Button::new(text)
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(8))
        .min_size(Vec2::new(0.0, 32.0));
    let response = ui.add(button);
    response.widget_info(|| WidgetInfo::selected(Role::Tab, true, selected, section.label));
    response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

/// Paint simple 16x16 vector stroke icons matching the 24x24 SVG paths in the design.
fn paint_section_icon(painter: &Painter, rect: Rect, tab: SettingsTab, color: Color32) {
    let pt = |x: f32, y: f32| {
        Pos2::new(
            rect.min.x + rect.width() * (x / 24.0),
            rect.min.y + rect.height() * (y / 24.0),
        )
    };
    let stroke = Stroke::new(1.5, color);

    match tab {
        SettingsTab::General => {
            painter.line_segment([pt(4.0, 6.0), pt(20.0, 6.0)], stroke);
            painter.line_segment([pt(4.0, 12.0), pt(20.0, 12.0)], stroke);
            painter.line_segment([pt(4.0, 18.0), pt(20.0, 18.0)], stroke);
            painter.line_segment([pt(9.0, 4.0), pt(9.0, 8.0)], stroke);
            painter.line_segment([pt(15.0, 10.0), pt(15.0, 14.0)], stroke);
            painter.line_segment([pt(7.0, 16.0), pt(7.0, 20.0)], stroke);
        }
        SettingsTab::Workspaces => {
            for (x, y) in [(4.0, 5.0), (13.0, 5.0), (4.0, 13.0), (13.0, 13.0)] {
                painter.rect_stroke(
                    Rect::from_min_max(pt(x, y), pt(x + 7.0, y + 6.0)),
                    CornerRadius::same(1),
                    stroke,
                    StrokeKind::Middle,
                );
            }
        }
        SettingsTab::Shortcuts => {
            painter.rect_stroke(
                Rect::from_min_max(pt(3.0, 7.0), pt(21.0, 17.0)),
                CornerRadius::same(2),
                stroke,
                StrokeKind::Middle,
            );
            for x in [7.0, 11.0, 15.0] {
                painter.circle_filled(pt(x, 11.0), 1.0, color);
            }
            painter.line_segment([pt(8.0, 14.0), pt(16.0, 14.0)], stroke);
        }
        SettingsTab::Agents | SettingsTab::HomeAgents => {
            let pts = vec![
                pt(12.0, 3.0),
                pt(14.5, 8.5),
                pt(20.0, 11.0),
                pt(14.5, 13.5),
                pt(12.0, 19.0),
                pt(9.5, 13.5),
                pt(4.0, 11.0),
                pt(9.5, 8.5),
            ];
            painter.add(egui::Shape::closed_line(pts, stroke));
        }
        SettingsTab::Presets => {
            for y in [4.0, 10.0, 16.0] {
                painter.rect_stroke(
                    Rect::from_min_max(pt(5.0, y), pt(19.0, y + 4.0)),
                    CornerRadius::same(1),
                    stroke,
                    StrokeKind::Middle,
                );
            }
        }
        SettingsTab::Secrets | SettingsTab::HomeSecrets => {
            let radius = rect.width() * (3.6 / 24.0);
            painter.circle_stroke(pt(15.0, 8.5), radius, stroke);
            painter.line_segment([pt(12.2, 11.3), pt(5.0, 18.5)], stroke);
            painter.line_segment([pt(8.0, 15.5), pt(10.0, 17.5)], stroke);
            painter.line_segment([pt(5.5, 18.0), pt(7.5, 20.0)], stroke);
        }
        SettingsTab::RemoteBrowsers
        | SettingsTab::HomeConnections
        | SettingsTab::HomeBrowserRoutes
        | SettingsTab::RemoteDevices
        | SettingsTab::RemoteDesktop
        | SettingsTab::HomeStreaming
        | SettingsTab::Developer
        | SettingsTab::Advanced => {
            paint_remote_or_more_icon(painter, tab, color, stroke, pt);
        }
    }
}

fn paint_remote_or_more_icon(
    painter: &Painter,
    tab: SettingsTab,
    color: Color32,
    stroke: Stroke,
    pt: impl Fn(f32, f32) -> Pos2,
) {
    match tab {
        SettingsTab::RemoteBrowsers | SettingsTab::HomeConnections | SettingsTab::HomeBrowserRoutes => {
            painter.rect_stroke(
                Rect::from_min_max(pt(3.0, 5.0), pt(21.0, 19.0)),
                CornerRadius::same(2),
                stroke,
                StrokeKind::Middle,
            );
            painter.line_segment([pt(3.0, 9.0), pt(21.0, 9.0)], stroke);
            painter.circle_filled(pt(7.0, 7.0), 1.0, color);
        }
        SettingsTab::RemoteDesktop | SettingsTab::RemoteDevices | SettingsTab::HomeStreaming => {
            painter.rect_stroke(
                Rect::from_min_max(pt(3.0, 5.0), pt(21.0, 16.0)),
                CornerRadius::same(2),
                stroke,
                StrokeKind::Middle,
            );
            painter.line_segment([pt(12.0, 16.0), pt(12.0, 20.0)], stroke);
            painter.line_segment([pt(8.0, 20.0), pt(16.0, 20.0)], stroke);
        }
        SettingsTab::Developer => {
            painter.add(egui::Shape::line(
                vec![
                    pt(3.0, 12.0),
                    pt(7.5, 12.0),
                    pt(10.0, 5.5),
                    pt(14.0, 18.5),
                    pt(16.5, 12.0),
                    pt(21.0, 12.0),
                ],
                stroke,
            ));
        }
        SettingsTab::Advanced => {
            painter.add(egui::Shape::line(
                vec![pt(8.0, 6.0), pt(3.0, 12.0), pt(8.0, 18.0)],
                stroke,
            ));
            painter.add(egui::Shape::line(
                vec![pt(16.0, 6.0), pt(21.0, 12.0), pt(16.0, 18.0)],
                stroke,
            ));
            painter.line_segment([pt(13.0, 5.0), pt(11.0, 19.0)], stroke);
        }
        _ => {}
    }
}
