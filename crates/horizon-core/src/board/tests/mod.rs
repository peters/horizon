use crate::panel::{PanelKind, PanelOptions};

mod alignment;
mod core;
mod disposal;
mod layout;
mod panel_working_directory;
mod reordering;
mod tidy;
mod workspace;
mod workspace_separation;

/// Shell panels with the default program: `/bin/bash` when `SHELL` is unset (#688).
fn shell_panel_options() -> PanelOptions {
    PanelOptions::default()
}

fn editor_panel_options() -> PanelOptions {
    PanelOptions {
        kind: PanelKind::Device,
        command: Some("127.0.0.1:5900".to_string()),
        ..PanelOptions::default()
    }
}
