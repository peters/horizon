//! Saving a discovered host as a preset, so any workspace can add it later.
use horizon_core::{PanelKind, PanelResume, PresetConfig};

use super::launch::RemoteLaunch;
use crate::app::HorizonApp;
use crate::remote_hosts_overlay::RemoteConnectMode;

/// The preset a host row's "Save SSH shortcut" stores. Names follow the
/// discovered `SSH: <alias>` presets so the two never duplicate each other.
pub(in crate::app) fn remote_host_shortcut(launch: RemoteLaunch) -> PresetConfig {
    let RemoteConnectMode::Ssh = launch.mode;
    PresetConfig {
        name: format!("{}: {}", launch.mode.label(), launch.label.trim()),
        alias: None,
        kind: PanelKind::Ssh,
        command: None,
        args: Vec::new(),
        resume: PanelResume::Fresh,
        ssh_connection: Some(launch.connection),
    }
}

impl HorizonApp {
    /// Persist the host as a preset and return the preset's name. A preset
    /// with that name is replaced, so re-saving updates its connection.
    pub(in crate::app) fn save_remote_host_shortcut(&mut self, launch: RemoteLaunch) -> Option<String> {
        if !launch.connection.is_valid() {
            return None;
        }
        let preset = remote_host_shortcut(launch);
        let name = preset.name.clone();
        let saved = self.persist_config_change("presets", |config| {
            upsert_preset(&mut config.presets, preset);
        });
        saved.then_some(name)
    }
}

/// Replace the preset with the same name (case-insensitively) or append.
fn upsert_preset(presets: &mut Vec<PresetConfig>, preset: PresetConfig) {
    match presets
        .iter_mut()
        .find(|existing| existing.name.eq_ignore_ascii_case(&preset.name))
    {
        Some(existing) => *existing = preset,
        None => presets.push(preset),
    }
}
