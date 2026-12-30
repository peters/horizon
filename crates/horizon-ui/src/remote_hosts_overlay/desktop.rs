//! The desktop of a host: the mode of the list, the button on its row and the question before the first permission.
use egui::{Button, CornerRadius, FontId, Margin, Rect, RichText, Stroke, Ui, UiBuilder, Vec2};
use horizon_core::{AllowedDesktop, ManagedTargetId, RemoteHost, SshConnection};

use super::RemoteConnectMode;
use super::controls::RowMenuChoice;
use crate::theme;

const BUTTON_SIZE: Vec2 = Vec2::new(98.0, 20.0);
const BUTTON_MARGIN: f32 = 6.0;

/// What a click on a host opens. VNC is only for a computer whose desktop Horizon cannot open itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum OverlayMode {
    #[default]
    Ssh,
    Desktop,
}

impl OverlayMode {
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Ssh => "SSH",
            Self::Desktop => "Desktop",
        }
    }

    pub(super) const fn toggled(self) -> Self {
        match self {
            Self::Ssh => Self::Desktop,
            Self::Desktop => Self::Ssh,
        }
    }

    pub(super) const fn hint(self) -> &'static str {
        match self {
            Self::Ssh => "Open a terminal on the host over SSH (Tab switches)",
            Self::Desktop => "Open the screen of the host in Horizon (Tab switches)",
        }
    }
}

/// What this home can do with the desktop of one host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DesktopAccess {
    /// Only a Linux home can give the permission, and only for a Linux computer on the private network.
    Unavailable,
    CanAllow,
    Checking,
    Allowed,
}

impl DesktopAccess {
    pub(super) fn of(host: &RemoteHost, desktops: &[AllowedDesktop], checking: Option<&str>) -> Self {
        if target_of(host, desktops).is_some() {
            Self::Allowed
        } else if checking == Some(host.label.as_str()) {
            Self::Checking
        } else if cfg!(target_os = "linux")
            && host.sources.tailscale
            && host.os.as_deref().is_some_and(|os| os.eq_ignore_ascii_case("linux"))
            && !has_other_processor(&host.tags, std::env::consts::ARCH)
        {
            Self::CanAllow
        } else {
            Self::Unavailable
        }
    }

    pub(super) const fn menu_choices(self) -> &'static [RowMenuChoice] {
        match self {
            Self::Unavailable | Self::Checking => &[],
            Self::CanAllow => &[RowMenuChoice::AllowDesktop],
            Self::Allowed => &[RowMenuChoice::OpenDesktop, RowMenuChoice::RemoveDesktop],
        }
    }

    /// A list can have hundreds of hosts, so only the row that the person is at offers a new permission or VNC.
    pub(super) const fn button(self, mode: OverlayMode, at_row: bool) -> Option<RowButton> {
        let (text, choice) = match (self, mode) {
            (Self::Allowed, _) => ("Open desktop", Some(RowMenuChoice::OpenDesktop)),
            (Self::Checking, _) => ("Checking\u{2026}", None),
            (Self::CanAllow, _) if at_row => ("Allow desktop", Some(RowMenuChoice::AllowDesktop)),
            (Self::Unavailable, OverlayMode::Desktop) if at_row => {
                ("Open VNC", Some(RowMenuChoice::Open(RemoteConnectMode::Vnc)))
            }
            (Self::CanAllow | Self::Unavailable, _) => return None,
        };
        Some(RowButton { text, choice })
    }
}

/// The button at the end of a row. Without a choice it only tells what happens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RowButton {
    text: &'static str,
    choice: Option<RowMenuChoice>,
}

/// The network does not tell the processor of a computer, but its tags often do. A computer without such a tag gets
/// the real check later.
fn has_other_processor(tags: &[String], home: &str) -> bool {
    let mut named = tags
        .iter()
        .filter_map(|tag| match tag.rsplit(':').next().unwrap_or_default() {
            "x86-64" | "x86_64" | "amd64" => Some("x86_64"),
            "aarch64" | "arm64" => Some("aarch64"),
            _ => None,
        })
        .peekable();
    named.peek().is_some() && named.all(|processor| processor != home)
}

pub(super) fn target_of<'a>(host: &RemoteHost, desktops: &'a [AllowedDesktop]) -> Option<&'a ManagedTargetId> {
    desktops
        .iter()
        .find(|desktop| desktop.is_for(host))
        .map(|desktop| &desktop.id)
}

/// The place of the button at the end of a row.
pub(super) fn button_rect(row: Rect) -> Rect {
    let center = egui::pos2(row.max.x - BUTTON_MARGIN - BUTTON_SIZE.x * 0.5, row.center().y);
    Rect::from_center_size(center, BUTTON_SIZE)
}

/// Draw above the row, so that a click on the button does not also open the row.
pub(super) fn render_button(ui: &mut Ui, row: Rect, id: egui::Id, button: RowButton) -> Option<RowMenuChoice> {
    let RowButton { text, choice } = button;
    let color = if choice == Some(RowMenuChoice::OpenDesktop) {
        theme::ACCENT()
    } else {
        theme::FG_SOFT()
    };
    let button = Button::new(RichText::new(text).font(FontId::proportional(11.0)).color(color))
        .corner_radius(CornerRadius::same(6))
        .min_size(BUTTON_SIZE);
    let rect = button_rect(row);
    let builder = UiBuilder::new().id_salt(id.with("desktop")).max_rect(rect);
    let response = ui
        .scope_builder(builder, |ui| {
            // The padding of a normal button is higher than the row.
            ui.spacing_mut().button_padding = Vec2::ZERO;
            ui.spacing_mut().interact_size.y = BUTTON_SIZE.y;
            ui.add_enabled_ui(choice.is_some(), |ui| ui.put(rect, button)).inner
        })
        .inner;
    choice.filter(|_| response.clicked())
}

/// The account that signs in to the computer owns the desktop.
pub(crate) fn sign_in_user(connection: &SshConnection) -> String {
    connection
        .user
        .clone()
        .filter(|user| !user.is_empty())
        .or_else(|| std::env::var("USER").ok())
        .unwrap_or_default()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Answer {
    Allow,
    Cancel,
}

/// A permission is for every device, so the person must read who gets it.
pub(super) fn render_question(ui: &mut Ui, width: f32, host: &RemoteHost, user: &str) -> Option<Answer> {
    let mut answer = None;
    egui::Frame::new()
        .fill(theme::alpha(theme::ACCENT(), 18))
        .stroke(Stroke::new(1.0_f32, theme::alpha(theme::ACCENT(), 120)))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(width - 24.0);
            ui.label(
                RichText::new(format!("Allow the desktop of {user} on {}?", host.label))
                    .strong()
                    .color(theme::FG()),
            );
            ui.label(
                RichText::new(
                    "All your devices with full access can then see and control it, also when the screen is locked. \
                     It locks again when you close it. Type user@ in the filter to select another user.",
                )
                .size(12.0)
                .color(theme::FG_SOFT()),
            );
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button("Allow and open").clicked() {
                    answer = Some(Answer::Allow);
                }
                if ui.button("Cancel").clicked() {
                    answer = Some(Answer::Cancel);
                }
            });
        });
    answer
}

#[cfg(test)]
mod tests {
    use horizon_core::{RemoteHostCatalog, RemoteHostConnectionSummary, RemoteHostSources, RemoteHostStatus};

    use super::super::{RemoteHostsOverlay, RemoteHostsOverlayAction, RemoteHostsOverlayInputs, WorkspaceChoice};
    use super::*;
    use crate::test_egui::DiscardTextures;

    fn host(label: &str, os: &str) -> RemoteHost {
        RemoteHost {
            label: label.into(),
            ssh_connection: SshConnection {
                host: format!("{label}.example.test"),
                user: Some("support".into()),
                ..SshConnection::default()
            },
            sources: RemoteHostSources {
                tailscale: true,
                ..RemoteHostSources::default()
            },
            status: RemoteHostStatus::Online,
            last_seen_secs: None,
            os: Some(os.into()),
            hostname: None,
            tags: Vec::new(),
            ips: vec!["192.0.2.7".into()],
            default_folder: None,
            machine_facts: None,
        }
    }

    fn allowed(host: &str) -> AllowedDesktop {
        AllowedDesktop {
            id: ManagedTargetId::parse("workshop").expect("name"),
            host: host.into(),
            status: RemoteHostStatus::Online,
            last_seen_secs: None,
        }
    }

    struct View {
        ctx: egui::Context,
        overlay: RemoteHostsOverlay,
        catalog: RemoteHostCatalog,
        desktops: Vec<AllowedDesktop>,
    }

    impl View {
        fn new(desktops: Vec<AllowedDesktop>) -> Self {
            let mut view = Self {
                ctx: egui::Context::default(),
                overlay: RemoteHostsOverlay::new(),
                catalog: RemoteHostCatalog {
                    hosts: vec![host("workshop", "linux")],
                    refreshed_at: None,
                },
                desktops,
            };
            view.show(Vec::new());
            view
        }

        fn show(&mut self, events: Vec<egui::Event>) -> (Vec<(String, Rect)>, RemoteHostsOverlayAction) {
            let summaries = [RemoteHostConnectionSummary::default()];
            let mut action = RemoteHostsOverlayAction::None;
            let input = egui::RawInput {
                events,
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0))),
                ..Default::default()
            };
            let run = self.ctx.run_ui(input, |ui| {
                action = self.overlay.show(
                    ui.ctx(),
                    &RemoteHostsOverlayInputs {
                        catalog: &self.catalog,
                        connection_summaries: &summaries,
                        refresh_in_flight: false,
                        next_refresh_secs: None,
                        workspaces: &[],
                        default_workspace: "Remote Sessions",
                        desktops: &self.desktops,
                        checking_desktop: None,
                    },
                );
            });
            let output = run.discard_textures();
            let mut texts = Vec::new();
            for shape in &output.shapes {
                collect_texts(&shape.shape, &mut texts);
            }
            (texts, action)
        }

        fn click(&mut self, text: &str) -> RemoteHostsOverlayAction {
            let (texts, _) = self.show(Vec::new());
            let found = texts.iter().rev().find(|(seen, _)| seen == text);
            let pos = found.unwrap_or_else(|| panic!("no {text:?} in {texts:?}")).1.center();
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            self.show(vec![egui::Event::PointerMoved(pos)]);
            self.show(vec![button(true)]);
            self.show(vec![button(false)]).1
        }

        fn has(&mut self, text: &str) -> bool {
            self.show(Vec::new()).0.iter().any(|(seen, _)| seen == text)
        }
    }

    /// One press with its release. Without the release, egui reads the next press as a held key.
    fn key(key: egui::Key) -> Vec<egui::Event> {
        [true, false]
            .map(|pressed| egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            })
            .to_vec()
    }

    fn collect_texts(shape: &egui::Shape, texts: &mut Vec<(String, Rect)>) {
        match shape {
            egui::Shape::Text(text) => {
                texts.push((
                    text.galley.text().to_owned(),
                    text.galley.rect.translate(text.pos.to_vec2()),
                ));
            }
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| collect_texts(shape, texts)),
            _ => {}
        }
    }

    #[test]
    #[cfg_attr(target_os = "macos", ignore = "only a Linux home gives the permission")]
    fn a_permission_needs_an_answer_to_the_question() {
        let mut view = View::new(Vec::new());
        let question = "Allow the desktop of support on workshop?";
        assert!(matches!(view.click("Allow desktop"), RemoteHostsOverlayAction::None));
        assert!(view.has(question));
        assert!(matches!(view.click("Cancel"), RemoteHostsOverlayAction::None));
        assert!(!view.has(question));

        view.click("Allow desktop");
        let RemoteHostsOverlayAction::AllowDesktop {
            host,
            user,
            destination,
        } = view.click("Allow and open")
        else {
            panic!("the answer allows the desktop");
        };
        assert_eq!((host.label.as_str(), user.as_str()), ("workshop", "support"));
        assert_eq!(destination, WorkspaceChoice::default());
        assert!(!view.has(question));
    }

    #[test]
    #[cfg_attr(target_os = "macos", ignore = "only a Linux home gives the permission")]
    fn enter_and_escape_do_not_give_a_permission() {
        let mut view = View::new(Vec::new());
        view.click("Allow desktop");
        assert!(matches!(
            view.show(key(egui::Key::Enter)).1,
            RemoteHostsOverlayAction::None
        ));
        assert!(matches!(
            view.show(key(egui::Key::Escape)).1,
            RemoteHostsOverlayAction::None
        ));
        assert!(!view.has("Cancel"), "the first Escape ends the question only");
        assert!(matches!(
            view.show(key(egui::Key::Escape)).1,
            RemoteHostsOverlayAction::Cancelled
        ));
    }

    #[test]
    fn an_allowed_computer_opens_from_its_row() {
        let mut view = View::new(vec![allowed("workshop.example.test")]);
        assert!(!view.has("Allow desktop"));
        let RemoteHostsOverlayAction::OpenDesktop { target, destination } = view.click("Open desktop") else {
            panic!("the button opens the desktop");
        };
        assert_eq!((target.as_str(), destination), ("workshop", WorkspaceChoice::default()));
    }

    #[test]
    fn enter_in_desktop_mode_opens_an_allowed_computer() {
        let mut view = View::new(vec![allowed("workshop.example.test")]);
        view.show(key(egui::Key::Tab));
        let (_, action) = view.show(key(egui::Key::Enter));
        let RemoteHostsOverlayAction::OpenDesktop { target, .. } = action else {
            panic!("Enter opens the desktop, not {action:?}");
        };
        assert_eq!(target.as_str(), "workshop");
    }

    #[test]
    #[cfg_attr(target_os = "macos", ignore = "only a Linux home gives the permission")]
    fn a_new_computer_in_desktop_mode_gets_the_question_and_a_mode_change_ends_it() {
        let mut view = View::new(Vec::new());
        view.show(key(egui::Key::Tab));
        for _ in 0..2 {
            let (_, action) = view.show(key(egui::Key::Enter));
            assert!(matches!(action, RemoteHostsOverlayAction::None), "{action:?}");
            assert!(view.has("Allow and open"));
        }
        view.show(key(egui::Key::Tab));
        assert!(!view.has("Allow and open"));
        let (_, action) = view.show(key(egui::Key::Enter));
        assert!(matches!(
            action,
            RemoteHostsOverlayAction::Open {
                mode: RemoteConnectMode::Ssh,
                ..
            }
        ));
    }

    #[test]
    fn a_computer_without_a_horizon_desktop_opens_over_vnc() {
        let mut view = View::new(Vec::new());
        view.catalog.hosts = vec![host("office", "macOS")];
        assert!(!view.has("Open VNC"), "SSH mode offers no picture here");
        view.click("Desktop");
        let is_vnc = |action| {
            matches!(
                action,
                RemoteHostsOverlayAction::Open {
                    mode: RemoteConnectMode::Vnc,
                    ..
                }
            )
        };
        assert!(is_vnc(view.click("Open VNC")));
        assert!(is_vnc(view.show(key(egui::Key::Enter)).1));
    }

    #[test]
    fn a_tag_can_tell_that_the_processor_is_different() {
        let other = |tags: &[&str], home| {
            let tags: Vec<String> = tags.iter().map(|tag| (*tag).to_owned()).collect();
            has_other_processor(&tags, home)
        };
        assert!(other(&["tag:aarch64", "tag:node"], "x86_64"));
        assert!(!other(&["tag:aarch64"], "aarch64"));
        assert!(!other(&["tag:node", "tag:x86-64"], "x86_64"));
        assert!(other(&["tag:amd64"], "aarch64"));
        assert!(!other(&["tag:node"], "x86_64"), "no tag tells nothing");
        assert!(
            !other(&["tag:aarch64", "tag:x86-64"], "x86_64"),
            "unclear tags get the check"
        );
    }

    #[test]
    #[cfg_attr(target_os = "macos", ignore = "only a Linux home gives the permission")]
    fn only_a_linux_computer_of_the_network_can_get_the_permission() {
        let linux = host("workshop", "linux");
        assert_eq!(DesktopAccess::of(&linux, &[], None), DesktopAccess::CanAllow);
        assert_eq!(
            DesktopAccess::of(&linux, &[], Some("workshop")),
            DesktopAccess::Checking
        );
        assert_eq!(DesktopAccess::of(&linux, &[], Some("office")), DesktopAccess::CanAllow);
        for address in ["Workshop.example.test", "192.0.2.7"] {
            assert_eq!(
                DesktopAccess::of(&linux, &[allowed(address)], None),
                DesktopAccess::Allowed
            );
        }
        let other = [allowed("office.example.test")];
        assert_eq!(DesktopAccess::of(&linux, &other, None), DesktopAccess::CanAllow);

        let mac = host("workshop", "macOS");
        assert_eq!(DesktopAccess::of(&mac, &[], None), DesktopAccess::Unavailable);
        let mut outside = linux;
        outside.sources.tailscale = false;
        assert_eq!(DesktopAccess::of(&outside, &[], None), DesktopAccess::Unavailable);
    }
}
