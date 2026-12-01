//! Workspace **Place** menu entries, inline remote folder editor, and shared menu renderer.

use egui::Button;
use horizon_core::machines_file::validate_remote_folder;
use horizon_core::{Error, RemoteHostCatalog, WorkspacePlace};

use crate::app::util::{chrome_button, primary_button};
use crate::theme;

pub(in crate::app) const THIS_COMPUTER: &str = "This computer";
pub(in crate::app) const GONE: &str = "(gone)";
const CHECK_MARK: &str = "\u{2713}";
const SCROLL_FROM_ENTRIES: usize = 7;
const FOLDER_INPUT_WIDTH: f32 = 200.0;
const FALLBACK_FOLDER_HINT: &str = "/path/on/machine";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct PlaceEntry {
    pub(in crate::app) label: String,
    pub(in crate::app) place: WorkspacePlace,
    pub(in crate::app) current: bool,
    pub(in crate::app) gone: bool,
}

#[derive(Clone, Default)]
struct RemoteFolderDraft {
    place: WorkspacePlace,
    draft: String,
    error: Option<String>,
    last_frame: u64,
}

/// Build the Place menu entries for a workspace currently in `place`.
///
/// Selecting a different machine starts with `folder: None`; re-selecting the
/// current machine keeps any configured workspace remote folder.
pub(in crate::app) fn entries(place: &WorkspacePlace, catalog: &RemoteHostCatalog) -> Vec<PlaceEntry> {
    let mut list = vec![PlaceEntry {
        label: THIS_COMPUTER.to_owned(),
        place: WorkspacePlace::Local,
        current: place.is_local(),
        gone: false,
    }];
    let mut place_is_present = false;
    for host in &catalog.hosts {
        let current = place.is_machine(&host.label);
        place_is_present |= current;
        list.push(PlaceEntry {
            label: host.label.clone(),
            place: place.placed_on(&host.label),
            current,
            gone: false,
        });
    }
    if let Some(name) = place.machine().filter(|_| !place_is_present) {
        list.push(PlaceEntry {
            label: format!("{name} {GONE}"),
            place: place.clone(),
            current: true,
            gone: true,
        });
    }
    list
}

/// Render the **Place** section (and inline **Remote folder** editor when placed
/// on a machine) inside a workspace context menu.
pub(in crate::app) fn show_place_menu(
    ui: &mut egui::Ui,
    place: &WorkspacePlace,
    catalog: &RemoteHostCatalog,
) -> Option<WorkspacePlace> {
    let list = entries(place, catalog);
    ui.label(egui::RichText::new("Place").size(11.0).color(theme::FG_DIM()))
        .on_hover_text(
            "New terminal and CLI agent panels of this workspace open here. Existing panels stay where they are.",
        );
    let mut chosen = if list.len() >= SCROLL_FROM_ENTRIES {
        egui::ScrollArea::vertical()
            .id_salt("workspace_place_entries")
            .max_height(180.0)
            .show(ui, |ui| render_place_rows(ui, &list))
            .inner
    } else {
        render_place_rows(ui, &list)
    };

    if chosen.is_none()
        && let Some(machine_name) = place.machine()
    {
        chosen = render_remote_folder_editor(ui, place, machine_name, catalog);
    }
    chosen
}

fn render_place_rows(ui: &mut egui::Ui, entries: &[PlaceEntry]) -> Option<WorkspacePlace> {
    let mut chosen = None;
    for entry in entries {
        let text = if entry.current {
            format!("{CHECK_MARK} {}", entry.label)
        } else {
            entry.label.clone()
        };
        let color = if entry.gone { theme::FG_DIM() } else { theme::FG_SOFT() };
        let mut row = ui.add_enabled(
            !entry.gone,
            Button::new(egui::RichText::new(text).size(12.0).color(color)).frame(false),
        );
        if entry.gone {
            row = row.on_disabled_hover_text("This machine is no longer in Horizon's remote host catalog.");
        }
        if row.clicked() {
            chosen = Some(entry.place.clone());
        }
    }
    chosen
}

fn render_remote_folder_editor(
    ui: &mut egui::Ui,
    place: &WorkspacePlace,
    machine_name: &str,
    catalog: &RemoteHostCatalog,
) -> Option<WorkspacePlace> {
    let state_id = ui.scope_id().with("workspace_remote_folder");
    let frame = ui.ctx().cumulative_frame_nr();
    let previous = ui.data(|data| data.get_temp::<RemoteFolderDraft>(state_id));
    let reopened = ui.input(|input| input.pointer.button_clicked(egui::PointerButton::Secondary))
        || previous
            .as_ref()
            .is_none_or(|prev| frame > prev.last_frame.saturating_add(1) || prev.place != *place);
    let mut state = if reopened {
        RemoteFolderDraft {
            place: place.clone(),
            draft: place.remote_folder().unwrap_or_default().to_owned(),
            error: None,
            last_frame: frame,
        }
    } else {
        previous.unwrap_or_default()
    };

    let placeholder = catalog
        .find(machine_name)
        .and_then(|host| host.default_folder.as_deref())
        .unwrap_or(FALLBACK_FOLDER_HINT);

    ui.add_space(6.0);
    ui.label(egui::RichText::new("Remote folder").size(11.0).color(theme::FG_DIM()))
        .on_hover_text("Starting directory on the machine for new remote tmux panels in this workspace.");

    let input_response = ui
        .scope(|ui| {
            ui.visuals_mut().weak_text_color = Some(theme::FG_DIM());
            ui.add(
                egui::TextEdit::singleline(&mut state.draft)
                    .id_salt("workspace_remote_folder_input")
                    .hint_text(placeholder)
                    .desired_width(FOLDER_INPUT_WIDTH)
                    .font(egui::FontId::proportional(11.5))
                    .text_color(theme::FG()),
            )
        })
        .inner;
    if input_response.changed() {
        state.error = None;
    }
    let enter_submitted = input_response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));

    let mut apply_clicked = false;
    let mut clear_clicked = false;
    ui.horizontal(|ui| {
        apply_clicked = ui.add(primary_button("Apply")).clicked();
        if place.remote_folder().is_some() {
            clear_clicked = ui.add(chrome_button("Clear")).clicked();
        }
    });

    let mut chosen = None;
    if clear_clicked {
        state.draft.clear();
        state.error = None;
        chosen = Some(place.with_remote_folder(None));
    } else if apply_clicked || enter_submitted {
        let candidate = state.draft.trim_matches(' ');
        match validate_remote_folder(candidate) {
            Ok(valid) => {
                state.draft.clone_from(&valid);
                state.error = None;
                chosen = Some(place.with_remote_folder(Some(&valid)));
            }
            Err(error) => {
                state.error = Some(validation_message(error));
                if enter_submitted {
                    input_response.request_focus();
                }
            }
        }
    }

    if let Some(ref message) = state.error {
        ui.allocate_ui_with_layout(
            egui::vec2(FOLDER_INPUT_WIDTH, 0.0),
            egui::Layout::top_down(egui::Align::LEFT),
            |ui| {
                ui.add(egui::Label::new(egui::RichText::new(message).size(10.5).color(theme::PALETTE_RED())).wrap());
            },
        );
    }

    state.last_frame = frame;
    ui.data_mut(|data| data.insert_temp(state_id, state));
    chosen
}

fn validation_message(error: Error) -> String {
    match error {
        Error::State(message) => message,
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use egui::{Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2};
    use horizon_core::{
        AppearanceTheme, RemoteHost, RemoteHostCatalog, RemoteHostSources, RemoteHostStatus, SshConnection,
        WorkspacePlace,
    };

    use super::{GONE, THIS_COMPUTER, entries, show_place_menu};
    use crate::test_egui::DiscardTextures;
    use crate::theme;

    fn host(label: &str, default_folder: Option<&str>) -> RemoteHost {
        RemoteHost {
            label: label.to_owned(),
            ssh_connection: SshConnection {
                host: "127.0.0.1".to_owned(),
                ..SshConnection::default()
            },
            sources: RemoteHostSources::default(),
            status: RemoteHostStatus::Online,
            last_seen_secs: None,
            os: None,
            hostname: None,
            tags: Vec::new(),
            ips: Vec::new(),
            default_folder: default_folder.map(str::to_owned),
            machine_facts: None,
        }
    }

    #[test]
    fn lists_this_computer_catalog_machines_and_marks_missing_machine_gone() {
        let catalog = RemoteHostCatalog {
            hosts: vec![host("gpu-box", Some("/workspace/repo")), host("build-1", None)],
            refreshed_at: None,
        };
        let local_entries = entries(&WorkspacePlace::Local, &catalog);
        assert_eq!(local_entries.len(), 3);
        assert_eq!(local_entries[0].label, THIS_COMPUTER);
        assert!(local_entries[0].current);

        let gone_entries = entries(&WorkspacePlace::Machine("retired-vm".to_owned()), &catalog);
        assert_eq!(gone_entries.len(), 4);
        let last = gone_entries.last().expect("gone entry");
        assert_eq!(last.label, format!("retired-vm {GONE}"));
        assert!(last.current);
        assert!(last.gone);

        // Switching to another machine resets folder to None; re-selecting current machine keeps it.
        let placed = WorkspacePlace::machine_with_folder("gpu-box", Some("/workspace/api"));
        let placed_entries = entries(&placed, &catalog);
        assert_eq!(placed_entries[0].place, WorkspacePlace::Local);
        assert_eq!(placed_entries[1].place, placed);
        assert_eq!(placed_entries[2].place, WorkspacePlace::Machine("build-1".to_owned()));
    }

    struct PlaceMenuHarness {
        ctx: Context,
        catalog: RemoteHostCatalog,
        menu_id: egui::Id,
    }

    impl PlaceMenuHarness {
        fn new() -> Self {
            let ctx = Context::default();
            theme::apply(&ctx, AppearanceTheme::Dark);
            Self {
                ctx,
                catalog: RemoteHostCatalog {
                    hosts: vec![host("gpu-box", Some("/workspace/default"))],
                    refreshed_at: None,
                },
                menu_id: egui::Id::NULL,
            }
        }

        fn frame(
            &mut self,
            place: &WorkspacePlace,
            events: Vec<Event>,
            force_open: bool,
        ) -> (egui::FullOutput, Option<WorkspacePlace>) {
            let mut chosen_this_frame = None;
            let mut menu_id = self.menu_id;
            let catalog = &self.catalog;
            let output = self
                .ctx
                .run_ui(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
                        events,
                        ..RawInput::default()
                    },
                    |ui| {
                        let launcher = ui.button("Workspace");
                        let mut popup = egui::Popup::context_menu(&launcher)
                            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                            .at_position(Pos2::new(30.0, 50.0));
                        menu_id = popup.get_id();
                        if force_open {
                            popup = popup.open_memory(Some(egui::SetOpenCommand::Bool(true)));
                        }
                        popup.show(|ui| {
                            if let Some(chosen) = show_place_menu(ui, place, catalog) {
                                chosen_this_frame = Some(chosen);
                                ui.close();
                            }
                        });
                    },
                )
                .discard_textures();
            self.menu_id = menu_id;
            (output, chosen_this_frame)
        }

        fn click(&mut self, place: &WorkspacePlace, pos: Pos2) -> Option<WorkspacePlace> {
            let mut chosen = None;
            for pressed in [true, false] {
                let (_, emitted) = self.frame(
                    place,
                    vec![
                        Event::PointerMoved(pos),
                        Event::PointerButton {
                            pos,
                            button: PointerButton::Primary,
                            pressed,
                            modifiers: Modifiers::NONE,
                        },
                    ],
                    false,
                );
                chosen = emitted.or(chosen);
            }
            chosen
        }
    }

    fn text_center(output: &egui::FullOutput, needle: &str) -> Option<Pos2> {
        output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) if text.galley.text().contains(needle) => {
                Some(text.pos + text.galley.size() * 0.5)
            }
            _ => None,
        })
    }

    #[test]
    fn remote_folder_editor_validates_and_applies_on_enter() {
        let mut harness = PlaceMenuHarness::new();
        let place = WorkspacePlace::Machine("gpu-box".to_owned());
        let _ = harness.frame(&place, Vec::new(), true);
        let (output, _) = harness.frame(&place, Vec::new(), false);
        let hint_pos = text_center(&output, "/workspace/default").expect("default_folder placeholder shown");

        assert_eq!(harness.click(&place, hint_pos), None);
        assert!(egui::Popup::is_id_open(&harness.ctx, harness.menu_id));

        let _ = harness.frame(&place, vec![Event::Text("relative/dir".to_owned())], false);
        let (_, bad_chosen) = harness.frame(
            &place,
            vec![Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
            false,
        );
        assert_eq!(bad_chosen, None);
        assert!(egui::Popup::is_id_open(&harness.ctx, harness.menu_id));
        let (err_out, _) = harness.frame(&place, Vec::new(), false);
        assert!(
            text_center(&err_out, "starting with '/'").is_some(),
            "inline validation error must render"
        );

        let _ = harness.frame(
            &place,
            vec![
                Event::Key {
                    key: Key::A,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::COMMAND,
                },
                Event::Text("/workspace/api".to_owned()),
            ],
            false,
        );
        let (_, chosen_enter) = harness.frame(
            &place,
            vec![Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
            false,
        );
        assert_eq!(
            chosen_enter,
            Some(WorkspacePlace::machine_with_folder("gpu-box", Some("/workspace/api")))
        );
    }

    #[test]
    fn remote_folder_editor_clears_existing_override() {
        let mut harness = PlaceMenuHarness::new();
        let place = WorkspacePlace::machine_with_folder("gpu-box", Some("/workspace/api"));
        let _ = harness.frame(&place, Vec::new(), true);
        let (output, _) = harness.frame(&place, Vec::new(), false);
        let clear_pos = text_center(&output, "Clear").expect("Clear button shown when override is set");
        assert_eq!(
            harness.click(&place, clear_pos),
            Some(WorkspacePlace::Machine("gpu-box".to_owned()))
        );
    }
}
