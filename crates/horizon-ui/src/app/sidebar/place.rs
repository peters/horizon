//! Workspace **Place** menu entries and shared menu renderer.

use egui::Button;
use horizon_core::{RemoteHostCatalog, WorkspacePlace};

use crate::theme;

pub(in crate::app) const THIS_COMPUTER: &str = "This computer";
pub(in crate::app) const GONE: &str = "(gone)";
const CHECK_MARK: &str = "\u{2713}";
const SCROLL_FROM_ENTRIES: usize = 7;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct PlaceEntry {
    pub(in crate::app) label: String,
    pub(in crate::app) place: WorkspacePlace,
    pub(in crate::app) current: bool,
    pub(in crate::app) gone: bool,
}

/// Build the Place menu entries for a workspace currently in `place`.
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
            place: WorkspacePlace::Machine(host.label.clone()),
            current,
            gone: false,
        });
    }
    if let Some(name) = place.machine().filter(|_| !place_is_present) {
        list.push(PlaceEntry {
            label: format!("{name} {GONE}"),
            place: WorkspacePlace::Machine(name.to_owned()),
            current: true,
            gone: true,
        });
    }
    list
}

/// Render the **Place** section inside a workspace context menu.
pub(in crate::app) fn show_place_menu(ui: &mut egui::Ui, entries: &[PlaceEntry]) -> Option<WorkspacePlace> {
    ui.label(egui::RichText::new("Place").size(11.0).color(theme::FG_DIM()))
        .on_hover_text(
            "New terminal and CLI agent panels of this workspace open here. Existing panels stay where they are.",
        );
    if entries.len() >= SCROLL_FROM_ENTRIES {
        egui::ScrollArea::vertical()
            .id_salt("workspace_place_entries")
            .max_height(180.0)
            .show(ui, |ui| render_place_rows(ui, entries))
            .inner
    } else {
        render_place_rows(ui, entries)
    }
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

#[cfg(test)]
mod tests {
    use horizon_core::{
        RemoteHost, RemoteHostCatalog, RemoteHostSources, RemoteHostStatus, SshConnection, WorkspacePlace,
    };

    use super::{GONE, THIS_COMPUTER, entries};

    fn host(label: &str) -> RemoteHost {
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
            default_folder: None,
            machine_facts: None,
        }
    }

    #[test]
    fn lists_this_computer_catalog_machines_and_marks_missing_machine_gone() {
        let catalog = RemoteHostCatalog {
            hosts: vec![host("gpu-box"), host("build-1")],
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
    }
}
