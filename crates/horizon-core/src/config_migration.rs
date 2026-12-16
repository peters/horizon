use crate::config::{
    Config, PresetConfig, SyncConfig, default_agy_preset, default_claude_preset, default_codex_preset,
    default_kilo_preset, default_opencode_preset, insert_missing_agy_presets, insert_missing_browser_preset,
    insert_missing_grok_presets, insert_missing_kilo_presets, insert_missing_opencode_presets,
    insert_missing_pi_presets, migrate_agy_presets,
};
use crate::error::{Error, Result};
use crate::panel::{PanelKind, PanelResume};
use crate::shortcuts::ShortcutBinding;

pub const CURRENT_CONFIG_VERSION: u32 = 19;

/// Run any pending migrations on `config` and write back to disk.
///
/// Returns `true` if a migration was applied.
///
/// # Errors
///
/// Returns an error if an unrecognised config version is encountered.
/// Run any pending migrations on `config` without touching the disk, for
/// callers that rewrite the file themselves in one atomic step.
///
/// Returns `true` if a migration was applied.
///
/// # Errors
///
/// Returns an error if an unrecognised config version is encountered or the
/// migrated configuration does not validate.
pub fn migrate_in_memory(config: &mut Config) -> Result<bool> {
    if config.version >= CURRENT_CONFIG_VERSION {
        return Ok(false);
    }

    let mut version = config.version;
    while version < CURRENT_CONFIG_VERSION {
        match version {
            1 => migrate_v1_to_v2(config),
            2 => migrate_v2_to_v3(config),
            3 => migrate_v3_to_v4(config),
            4 => migrate_v4_to_v5(config),
            5 => migrate_v5_to_v6(config),
            6 => migrate_v6_to_v7(config),
            7 => migrate_v7_to_v8(config),
            8 => migrate_v8_to_v9(config),
            9 => migrate_v9_to_v10(config),
            10 => migrate_v10_to_v11(config),
            11 => migrate_v11_to_v12(config),
            12 => migrate_v12_to_v13(config),
            13 => migrate_v13_to_v14(config),
            14 => migrate_v14_to_v15(config),
            15 => migrate_v15_to_v16(config),
            16 => migrate_v16_to_v17(config),
            17 => migrate_v17_to_v18(config),
            18 => migrate_v18_to_v19(config),
            _ => {
                return Err(Error::Config(format!(
                    "unknown config version {version}, expected 1..={CURRENT_CONFIG_VERSION}"
                )));
            }
        }
        version += 1;
    }

    config.version = CURRENT_CONFIG_VERSION;

    config.validate()?;

    Ok(true)
}

/// v1 -> v2: move all Ctrl+Key shortcuts to Ctrl+Shift+Key.
///
/// Only rewrites bindings that still match the old v1 defaults so that
/// user-customised shortcuts are left untouched.
fn migrate_v1_to_v2(config: &mut Config) {
    rewrite(&mut config.shortcuts.command_palette, "Ctrl+K", "Ctrl+Shift+K");
    rewrite(&mut config.shortcuts.new_terminal, "Ctrl+N", "Ctrl+Shift+N");
    rewrite(&mut config.shortcuts.open_remote_hosts, "Ctrl+Shift+R", "Ctrl+Shift+H");
    rewrite(&mut config.shortcuts.toggle_sidebar, "Ctrl+B", "Ctrl+Shift+B");
    rewrite(&mut config.shortcuts.toggle_hud, "Ctrl+Shift+H", "Ctrl+Shift+U");
    rewrite(&mut config.shortcuts.toggle_settings, "Ctrl+,", "Ctrl+Shift+Comma");
    rewrite(&mut config.shortcuts.zoom_reset, "Ctrl+0", "Ctrl+Shift+0");
    rewrite(&mut config.shortcuts.zoom_in, "Ctrl+Plus", "Ctrl+Shift+Plus");
    rewrite(&mut config.shortcuts.zoom_out, "Ctrl+Minus", "Ctrl+Shift+Minus");
    rewrite(&mut config.shortcuts.fullscreen_window, "Ctrl+F11", "Ctrl+Shift+F11");
}

/// v2 -> v3: add default `OpenCode` presets when they are missing.
///
/// This migration is additive and preserves custom presets.
fn migrate_v2_to_v3(config: &mut Config) {
    insert_missing_opencode_presets(&mut config.presets);
}

/// v3 -> v4: add the default `KiloCode` preset when it is missing.
/// (The Gemini preset that originally shipped in v4 has been retired.)
fn migrate_v3_to_v4(config: &mut Config) {
    insert_missing_kilo_presets(&mut config.presets);
}

/// v4 -> v5: restore the standard zoom/reset bindings.
///
/// Only rewrites bindings that still match the v4 defaults so that
/// user-customised shortcuts are left untouched.
fn migrate_v4_to_v5(config: &mut Config) {
    rewrite(&mut config.shortcuts.zoom_reset, "Ctrl+Shift+0", "Ctrl+0");
    rewrite(&mut config.shortcuts.zoom_in, "Ctrl+Shift+Plus", "Ctrl+Plus");
    rewrite(&mut config.shortcuts.zoom_out, "Ctrl+Shift+Minus", "Ctrl+Minus");
}

/// v5 -> v6: add the appearance block with the default auto theme.
fn migrate_v5_to_v6(_config: &mut Config) {}

/// v6 -> v7: collapse the agent preset pairs that no longer carry meaningful
/// distinctions in their default shape.
///
/// codex-cli 0.128 boots into auto mode by default and Claude Code v2.1.83+
/// has `--permission-mode auto`, so the old interactive/hands-off split has
/// stopped buying anything for those two — auto mode is now the default
/// behavior, and the single `Codex` / `Claude Code` preset uses it without
/// further qualification. The `OpenCode` and `KiloCode` pairs only differed
/// by resume mode, and we prefer always-fresh as the single default. Drop
/// default-shaped variants of `Codex`, `Codex (YOLO)`, `Claude Code`,
/// `Claude Code (Auto)`, `OpenCode`, `OpenCode (Fresh)`, `KiloCode`, and
/// `KiloCode (Fresh)`, then insert each replacement at the position of the
/// first removed entry from its agent. User-customised presets are preserved.
fn migrate_v6_to_v7(config: &mut Config) {
    collapse_agent_presets(config, "Codex", default_codex_preset, |preset| {
        matches_default_codex(preset) || matches_default_yolo(preset)
    });
    collapse_agent_presets(config, "Claude Code", default_claude_preset, |preset| {
        matches_default_claude(preset) || matches_default_claude_auto(preset)
    });
    collapse_agent_presets(
        config,
        "OpenCode",
        default_opencode_preset,
        matches_default_opencode_pair,
    );
    collapse_agent_presets(config, "KiloCode", default_kilo_preset, matches_default_kilo_pair);
}

/// v7 -> v8: add the default `Pi` coding-agent preset when no Pi preset
/// already exists by name, alias, or kind.
fn migrate_v7_to_v8(config: &mut Config) {
    insert_missing_pi_presets(&mut config.presets);
}

/// v8 -> v9: add the default `Grok` coding-agent preset when it is missing.
fn migrate_v8_to_v9(config: &mut Config) {
    insert_missing_grok_presets(&mut config.presets);
}

/// v9 -> v10: add the Browser preset without disturbing custom presets.
fn migrate_v9_to_v10(config: &mut Config) {
    insert_missing_browser_preset(&mut config.presets);
}

/// v10 -> v11: obsolete top-level remote-development profiles are no longer
/// part of Config and are omitted when the migrated value is serialized.
/// Browser remote providers live under browser.remote and remain unchanged.
fn migrate_v10_to_v11(_config: &mut Config) {}

/// v11 -> v12: add the default `Agy` coding-agent preset when it is missing.
/// Retired `gemini` presets are scrubbed before deserialization.
fn migrate_v11_to_v12(config: &mut Config) {
    insert_missing_agy_presets(&mut config.presets);
}

/// v12 -> v13: upgrade custom `Command` presets that invoke `agy` to native
/// `PanelKind::Agy`, and add the default `Agy` preset when an unrelated `"ag"`
/// alias previously prevented `v11 -> v12` from inserting it.
fn migrate_v12_to_v13(config: &mut Config) {
    migrate_agy_presets(&mut config.presets);
}

/// v13 -> v14: enable Sync v2 by default on upgraded stores whose `sync`
/// section still holds the untouched v13 default (`enabled: false` with empty
/// `hub_url` and default fields). Customized sync sections stay unchanged.
fn migrate_v13_to_v14(config: &mut Config) {
    let v13_default = SyncConfig {
        enabled: false,
        ..SyncConfig::default()
    };
    if config.sync == v13_default {
        config.sync.enabled = true;
    }
}

/// v14 -> v15: default untouched `Agy` presets to `--mode auto` so they match
/// the hands-off default used by `Claude Code` (`--permission-mode auto`).
/// Customized `Agy` presets (custom args, command, name, alias, resume mode,
/// or SSH connection) stay unchanged.
fn migrate_v14_to_v15(config: &mut Config) {
    let default_args = default_agy_preset().args;
    for preset in &mut config.presets {
        if matches_default_v14_agy(preset) {
            preset.args.clone_from(&default_args);
        }
    }
}

fn matches_default_v14_agy(preset: &PresetConfig) -> bool {
    preset.name == "Agy"
        && matches!(preset.alias.as_deref(), Some("ag") | None)
        && preset.kind == PanelKind::Agy
        && preset.command.is_none()
        && preset.args.is_empty()
        && preset.resume == PanelResume::Fresh
        && preset.ssh_connection.is_none()
}

/// v15 -> v16: an untouched `Codex` preset names the automatic mode of its
/// program, as the `Claude Code` and `Agy` presets do. A preset with other
/// arguments, or with another command, name, alias, resume mode or SSH
/// connection, stays unchanged. The `Grok` preset keeps its empty arguments,
/// which its work continuation needs; the launch adds the mode.
fn migrate_v15_to_v16(config: &mut Config) {
    let default = default_codex_preset();
    for preset in &mut config.presets {
        if matches_default_v15_codex(preset, &default) {
            preset.args.clone_from(&default.args);
        }
    }
}

fn matches_default_v15_codex(preset: &PresetConfig, default: &PresetConfig) -> bool {
    preset.name == default.name
        && preset.alias == default.alias
        && preset.kind == default.kind
        && preset.command.is_none()
        && preset.args == ["--no-alt-screen"]
        && preset.resume == PanelResume::Fresh
        && preset.ssh_connection.is_none()
}

/// v16 -> v17: enable Conversation view once for stores below v17.
///
/// Earlier builds wrote the old default `conversation_view: false` whenever the
/// store was saved, so a stored `false` below v17 cannot be told apart from the
/// old default. After this one-time migration, an explicit `false` saved at v17
/// or above stays `false` across reloads and restarts. Per-kind view choices in
/// `features.conversation_views` stay untouched.
fn migrate_v16_to_v17(config: &mut Config) {
    config.features.conversation_view = true;
}

/// v17 -> v18: enable fixed minimum PTY width once for stores below v18.
///
/// Earlier builds wrote the old default `conversation_pty_width: follow_panel`
/// whenever the store was saved, so a stored `follow_panel` below v18 cannot
/// be told apart from the old default. After this one-time migration, an
/// explicit `follow_panel` saved at v18 or above stays `follow_panel` across
/// reloads and restarts.
fn migrate_v17_to_v18(config: &mut Config) {
    config.features.conversation_pty_width = crate::config::ConversationPtyWidthMode::Fixed;
}

/// v18 -> v19: turn on native Firefox automation minimization once for stores
/// below v19.
///
/// Earlier builds saved the old default `firefox_system_access: false`
/// whenever the browser section was stored. After this one-time migration,
/// an explicit `false` saved at v19 or above stays `false` across reloads and
/// restarts.
fn migrate_v18_to_v19(config: &mut Config) {
    config.browser.firefox_system_access = true;
}

/// Remove every preset matching `should_remove`, then insert `replacement()`
/// at the slot of the first removed preset (unless a preset named
/// `replacement_name` already exists).
fn collapse_agent_presets(
    config: &mut Config,
    replacement_name: &str,
    replacement: fn() -> PresetConfig,
    should_remove: impl Fn(&PresetConfig) -> bool,
) {
    let mut first_removed = None;
    let mut index = 0;
    while index < config.presets.len() {
        if should_remove(&config.presets[index]) {
            if first_removed.is_none() {
                first_removed = Some(index);
            }
            config.presets.remove(index);
        } else {
            index += 1;
        }
    }
    if !config.presets.iter().any(|preset| preset.name == replacement_name) {
        let position = first_removed.unwrap_or(config.presets.len()).min(config.presets.len());
        config.presets.insert(position, replacement());
    }
}

fn matches_default_codex(preset: &PresetConfig) -> bool {
    preset.name == "Codex"
        && preset.alias.as_deref() == Some("cx")
        && preset.kind == PanelKind::Codex
        && preset.command.is_none()
        && preset.args.as_slice() == ["--no-alt-screen"]
        && preset.resume == PanelResume::Last
}

/// Matches every `Codex (YOLO)` default that has shipped on `release/v0.2.6`:
/// the original `--yolo`, the broken `--full-auto` from commit `eff9335`, and
/// the explicit auto-mode args used in pre-release dev builds.
fn matches_default_yolo(preset: &PresetConfig) -> bool {
    if preset.name != "Codex (YOLO)"
        || preset.alias.as_deref() != Some("cxy")
        || preset.kind != PanelKind::Codex
        || preset.command.is_some()
        || preset.resume != PanelResume::Fresh
    {
        return false;
    }
    let args: Vec<&str> = preset.args.iter().map(String::as_str).collect();
    matches!(
        args.as_slice(),
        ["--yolo" | "--full-auto", "--no-alt-screen"]
            | [
                "--sandbox",
                "workspace-write",
                "--ask-for-approval",
                "on-request",
                "--no-alt-screen"
            ]
    )
}

fn matches_default_claude(preset: &PresetConfig) -> bool {
    preset.name == "Claude Code"
        && preset.alias.as_deref() == Some("cc")
        && preset.kind == PanelKind::Claude
        && preset.command.is_none()
        && preset.args.is_empty()
        && preset.resume == PanelResume::Last
}

/// Matches the `Claude Code (Auto)` default with either of the two arg shapes
/// it has shipped with: the original `--dangerously-skip-permissions` and the
/// `--permission-mode auto` form added later in v6.
fn matches_default_claude_auto(preset: &PresetConfig) -> bool {
    if preset.name != "Claude Code (Auto)"
        || preset.alias.as_deref() != Some("cca")
        || preset.kind != PanelKind::Claude
        || preset.command.is_some()
        || preset.resume != PanelResume::Fresh
    {
        return false;
    }
    let args: Vec<&str> = preset.args.iter().map(String::as_str).collect();
    matches!(
        args.as_slice(),
        ["--dangerously-skip-permissions"] | ["--permission-mode", "auto"]
    )
}

/// Matches either of the two default `OpenCode` presets that shipped together
/// up through v6: the resume-last `OpenCode` and the resume-fresh
/// `OpenCode (Fresh)`. v7 collapses both into the single always-fresh form.
fn matches_default_opencode_pair(preset: &PresetConfig) -> bool {
    if preset.kind != PanelKind::OpenCode || preset.command.is_some() || !preset.args.is_empty() {
        return false;
    }
    matches!(
        (preset.name.as_str(), preset.alias.as_deref(), &preset.resume),
        ("OpenCode", Some("oc"), PanelResume::Last) | ("OpenCode (Fresh)", Some("ocf"), PanelResume::Fresh)
    )
}

/// Matches either of the two default `KiloCode` presets that shipped together
/// up through v6: the resume-last `KiloCode` and the resume-fresh
/// `KiloCode (Fresh)`. v7 collapses both into the single always-fresh form.
fn matches_default_kilo_pair(preset: &PresetConfig) -> bool {
    if preset.kind != PanelKind::KiloCode || preset.command.is_some() || !preset.args.is_empty() {
        return false;
    }
    matches!(
        (preset.name.as_str(), preset.alias.as_deref(), &preset.resume),
        ("KiloCode", Some("kc"), PanelResume::Last) | ("KiloCode (Fresh)", Some("kcf"), PanelResume::Fresh)
    )
}

fn rewrite(field: &mut String, old_default: &str, new_default: &str) {
    if bindings_match(field, old_default) {
        *field = new_default.to_string();
    }
}

fn bindings_match(a: &str, b: &str) -> bool {
    match (ShortcutBinding::parse(a), ShortcutBinding::parse(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    mod agent_auto_mode;
    mod browser_webgl_defaults;
    mod conversation_pty_width;
    mod conversation_view;
    mod remote_development;

    use super::*;

    const V1_YAML: &str = "\
shortcuts:
  command_palette: Ctrl+K
  new_terminal: Ctrl+N
  open_remote_hosts: Ctrl+Shift+R
  toggle_sidebar: Ctrl+B
  toggle_hud: Ctrl+Shift+H
  toggle_settings: \"Ctrl+,\"
  reset_view: Ctrl+0
  zoom_in: Ctrl+Plus
  zoom_out: Ctrl+Minus
  fullscreen_window: Ctrl+F11
  save_editor: Ctrl+S
";

    const V2_YAML: &str = "\
version: 2
presets:
  - name: Shell
    alias: sh
    kind: shell
  - name: Codex
    alias: cx
    kind: codex
    args:
      - --no-alt-screen
    resume: last
";

    #[test]
    fn missing_version_defaults_to_one() {
        let config: Config = serde_yaml::from_str("{}\n").expect("should deserialize");
        assert_eq!(config.version, 1);
    }

    #[test]
    fn fresh_config_uses_current_version() {
        assert_eq!(Config::default().version, CURRENT_CONFIG_VERSION);
    }

    #[test]
    fn migration_rewrites_old_defaults() {
        let mut config: Config = serde_yaml::from_str(V1_YAML).expect("should deserialize");
        assert_eq!(config.shortcuts.command_palette, "Ctrl+K");

        migrate_v1_to_v2(&mut config);

        assert_eq!(config.shortcuts.command_palette, "Ctrl+Shift+K");
        assert_eq!(config.shortcuts.new_terminal, "Ctrl+Shift+N");
        assert_eq!(config.shortcuts.open_remote_hosts, "Ctrl+Shift+H");
        assert_eq!(config.shortcuts.toggle_sidebar, "Ctrl+Shift+B");
        assert_eq!(config.shortcuts.toggle_hud, "Ctrl+Shift+U");
        assert_eq!(config.shortcuts.toggle_settings, "Ctrl+Shift+Comma");
        assert_eq!(config.shortcuts.zoom_reset, "Ctrl+Shift+0");
        assert_eq!(config.shortcuts.zoom_in, "Ctrl+Shift+Plus");
        assert_eq!(config.shortcuts.zoom_out, "Ctrl+Shift+Minus");
        assert_eq!(config.shortcuts.fullscreen_window, "Ctrl+Shift+F11");
    }

    #[test]
    fn migration_preserves_custom_bindings() {
        let mut config: Config =
            serde_yaml::from_str("shortcuts:\n  command_palette: Alt+K\n  save_editor: Ctrl+Shift+X\n")
                .expect("should deserialize");

        migrate_v1_to_v2(&mut config);

        assert_eq!(config.shortcuts.command_palette, "Alt+K");
    }

    #[test]
    fn migration_skips_current_version() {
        let mut config = Config::default();

        let migrated = migrate_in_memory(&mut config).expect("should succeed");

        assert!(!migrated);
    }

    #[test]
    fn migration_persists_into_the_store() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("config.yaml");
        std::fs::write(&path, V1_YAML).expect("write");

        let mut config: Config = serde_yaml::from_str(V1_YAML).expect("should deserialize");
        let migrated = migrate_in_memory(&mut config).expect("should succeed");
        Config::save(&path, &config).expect("save");

        assert!(migrated);
        assert_eq!(config.version, CURRENT_CONFIG_VERSION);

        let stored = crate::config_store::ConfigStore::resolve(&path)
            .load()
            .expect("store")
            .expect("the store exists");
        assert_eq!(
            stored.config.version, CURRENT_CONFIG_VERSION,
            "the store holds the migrated version"
        );
        assert_eq!(
            std::fs::read_to_string(&path).expect("read the copy"),
            V1_YAML,
            "a save writes no YAML, so the copy still says what the person wrote"
        );
    }

    #[test]
    fn serialized_config_includes_version() {
        let yaml = Config::default().to_yaml().expect("should serialize");
        assert!(yaml.contains(&format!("version: {CURRENT_CONFIG_VERSION}")));
    }

    #[test]
    fn migration_restores_standard_zoom_shortcuts() {
        let mut config: Config = serde_yaml::from_str(
            "version: 4\nshortcuts:\n  reset_view: Ctrl+Shift+0\n  zoom_in: Ctrl+Shift+Plus\n  zoom_out: Ctrl+Shift+Minus\n",
        )
        .expect("should deserialize");

        migrate_v4_to_v5(&mut config);

        assert_eq!(config.shortcuts.zoom_reset, "Ctrl+0");
        assert_eq!(config.shortcuts.zoom_in, "Ctrl+Plus");
        assert_eq!(config.shortcuts.zoom_out, "Ctrl+Minus");
    }

    #[test]
    fn migration_to_v6_adds_default_appearance_block() {
        let mut config: Config = serde_yaml::from_str("version: 5\nworkspaces: []\n").expect("should deserialize");

        migrate_v5_to_v6(&mut config);

        let yaml = config.to_yaml().expect("should serialize");
        assert!(yaml.contains("appearance:"));
        assert!(yaml.contains("theme: auto"));
    }

    #[test]
    fn migration_adds_missing_opencode_presets() {
        let mut config: Config = serde_yaml::from_str(V2_YAML).expect("should deserialize");

        migrate_v2_to_v3(&mut config);

        let opencode = config
            .presets
            .iter()
            .find(|preset| preset.name == "OpenCode")
            .expect("OpenCode preset");
        assert_eq!(opencode.alias.as_deref(), Some("oc"));
        assert_eq!(opencode.resume, PanelResume::Fresh);
    }

    #[test]
    fn migration_does_not_duplicate_existing_opencode_presets() {
        let mut config: Config = serde_yaml::from_str(
            "\
version: 2
presets:
  - name: My OpenCode
    alias: custom-oc
    kind: open_code
    resume: last
  - name: OpenCode (Fresh)
    alias: ocf
    kind: open_code
    resume: fresh
",
        )
        .expect("should deserialize");

        migrate_v2_to_v3(&mut config);

        assert_eq!(
            config
                .presets
                .iter()
                .filter(|preset| preset.kind == crate::panel::PanelKind::OpenCode)
                .count(),
            2
        );
    }

    #[test]
    fn migration_adds_missing_kilo_preset() {
        let mut config: Config = serde_yaml::from_str(
            "\
version: 3
presets:
  - name: Shell
    alias: sh
    kind: shell
",
        )
        .expect("should deserialize");

        migrate_v3_to_v4(&mut config);

        let kilo = config
            .presets
            .iter()
            .find(|preset| preset.kind == crate::panel::PanelKind::KiloCode)
            .expect("KiloCode preset");
        assert_eq!(kilo.name, "KiloCode");
        assert_eq!(kilo.alias.as_deref(), Some("kc"));
        assert_eq!(kilo.resume, PanelResume::Fresh);
    }

    const V6_DEFAULT_AGENT_PRESETS_YAML: &str = "\
version: 6
presets:
  - name: Shell
    alias: sh
    kind: shell
    resume: fresh
  - name: Codex
    alias: cx
    kind: codex
    args:
      - --no-alt-screen
    resume: last
  - name: Codex (YOLO)
    alias: cxy
    kind: codex
    args:
      - --yolo
      - --no-alt-screen
    resume: fresh
  - name: Claude Code
    alias: cc
    kind: claude
    resume: last
  - name: Claude Code (Auto)
    alias: cca
    kind: claude
    args:
      - --dangerously-skip-permissions
    resume: fresh
  - name: OpenCode
    alias: oc
    kind: open_code
    resume: last
  - name: OpenCode (Fresh)
    alias: ocf
    kind: open_code
    resume: fresh
  - name: KiloCode
    alias: kc
    kind: kilo_code
    resume: last
  - name: KiloCode (Fresh)
    alias: kcf
    kind: kilo_code
    resume: fresh
";

    #[test]
    fn migration_v6_to_v7_collapses_default_agent_pairs() {
        let mut config: Config = serde_yaml::from_str(V6_DEFAULT_AGENT_PRESETS_YAML).expect("should deserialize");

        migrate_v6_to_v7(&mut config);

        let codex_presets: Vec<_> = config
            .presets
            .iter()
            .filter(|preset| preset.kind == PanelKind::Codex)
            .collect();
        assert_eq!(codex_presets.len(), 1, "should collapse to a single codex preset");
        assert_eq!(codex_presets[0].name, "Codex");
        assert_eq!(codex_presets[0].alias.as_deref(), Some("cx"));
        assert_eq!(codex_presets[0].args, ["--approve-for-me", "--no-alt-screen"]);
        assert_eq!(codex_presets[0].resume, PanelResume::Fresh);

        let claude_presets: Vec<_> = config
            .presets
            .iter()
            .filter(|preset| preset.kind == PanelKind::Claude)
            .collect();
        assert_eq!(claude_presets.len(), 1, "should collapse to a single claude preset");
        assert_eq!(claude_presets[0].name, "Claude Code");
        assert_eq!(claude_presets[0].alias.as_deref(), Some("cc"));
        assert_eq!(
            claude_presets[0].args,
            vec!["--permission-mode".to_string(), "auto".to_string()]
        );
        assert_eq!(claude_presets[0].resume, PanelResume::Fresh);

        let opencode_presets: Vec<_> = config
            .presets
            .iter()
            .filter(|preset| preset.kind == PanelKind::OpenCode)
            .collect();
        assert_eq!(opencode_presets.len(), 1, "should collapse to a single opencode preset");
        assert_eq!(opencode_presets[0].name, "OpenCode");
        assert_eq!(opencode_presets[0].alias.as_deref(), Some("oc"));
        assert!(opencode_presets[0].args.is_empty());
        assert_eq!(opencode_presets[0].resume, PanelResume::Fresh);

        let kilo_presets: Vec<_> = config
            .presets
            .iter()
            .filter(|preset| preset.kind == PanelKind::KiloCode)
            .collect();
        assert_eq!(kilo_presets.len(), 1, "should collapse to a single kilo preset");
        assert_eq!(kilo_presets[0].name, "KiloCode");
        assert_eq!(kilo_presets[0].alias.as_deref(), Some("kc"));
        assert!(kilo_presets[0].args.is_empty());
        assert_eq!(kilo_presets[0].resume, PanelResume::Fresh);
    }

    #[test]
    fn migration_v6_to_v7_inserts_replacements_at_first_removed_slot() {
        let mut config: Config = serde_yaml::from_str(V6_DEFAULT_AGENT_PRESETS_YAML).expect("should deserialize");

        migrate_v6_to_v7(&mut config);

        let codex_position = config
            .presets
            .iter()
            .position(|preset| preset.kind == PanelKind::Codex)
            .expect("codex preset position");
        assert_eq!(
            codex_position, 1,
            "Codex replacement should land at the first removed Codex slot"
        );
        let claude_position = config
            .presets
            .iter()
            .position(|preset| preset.kind == PanelKind::Claude)
            .expect("claude preset position");
        assert_eq!(
            claude_position, 2,
            "Claude replacement should land at the first removed Claude slot"
        );
        let opencode_position = config
            .presets
            .iter()
            .position(|preset| preset.kind == PanelKind::OpenCode)
            .expect("opencode preset position");
        assert_eq!(
            opencode_position, 3,
            "OpenCode replacement should land at the first removed OpenCode slot"
        );
        let kilo_position = config
            .presets
            .iter()
            .position(|preset| preset.kind == PanelKind::KiloCode)
            .expect("kilo preset position");
        assert_eq!(
            kilo_position, 4,
            "KiloCode replacement should land at the first removed KiloCode slot"
        );
    }

    #[test]
    fn migration_v6_to_v7_preserves_customised_opencode_presets() {
        let mut config: Config = serde_yaml::from_str(
            "\
version: 6
presets:
  - name: OpenCode
    alias: oc
    kind: open_code
    args:
      - --model
      - gpt-5
    resume: last
  - name: OpenCode (Fresh)
    alias: ocf
    kind: open_code
    resume: fresh
",
        )
        .expect("should deserialize");

        migrate_v6_to_v7(&mut config);

        // Customised OpenCode (has args) is preserved with its original name.
        let customised = config
            .presets
            .iter()
            .find(|preset| preset.alias.as_deref() == Some("oc") && !preset.args.is_empty())
            .expect("customised OpenCode preset should be preserved");
        assert_eq!(customised.name, "OpenCode");
        assert_eq!(customised.resume, PanelResume::Last);

        // Default-shaped OpenCode (Fresh) is removed; replacement is inserted.
        assert!(
            !config.presets.iter().any(|preset| preset.name == "OpenCode (Fresh)"),
            "default-shaped OpenCode (Fresh) should be removed"
        );
        // The replacement reuses the "OpenCode" name. Because the customised
        // preset already has that name, the replacement is not inserted —
        // collapse_agent_presets short-circuits when the target name exists.
        let opencode_count = config
            .presets
            .iter()
            .filter(|preset| preset.kind == PanelKind::OpenCode)
            .count();
        assert_eq!(opencode_count, 1, "only the customised preset should remain");
    }

    #[test]
    fn migration_v6_to_v7_handles_broken_full_auto_yolo_preset() {
        // Dev users who ran the broken commit (eff9335) ended up with
        // --full-auto in their YOLO preset; v6→v7 must still recognise and
        // replace it.
        let mut config: Config = serde_yaml::from_str(
            "\
version: 6
presets:
  - name: Codex (YOLO)
    alias: cxy
    kind: codex
    args:
      - --full-auto
      - --no-alt-screen
    resume: fresh
",
        )
        .expect("should deserialize");

        migrate_v6_to_v7(&mut config);

        assert!(!config.presets.iter().any(|preset| preset.name == "Codex (YOLO)"));
        let codex = config
            .presets
            .iter()
            .find(|preset| preset.name == "Codex")
            .expect("codex preset");
        assert_eq!(codex.args, ["--approve-for-me", "--no-alt-screen"]);
    }

    #[test]
    fn migration_v6_to_v7_preserves_customised_yolo_and_claude_auto_presets() {
        // User customised the Codex (YOLO) and Claude Code (Auto) presets with
        // extra args. Neither matches the default predicate, so both are kept,
        // and the new "Codex" / "Claude Code" replacements are inserted alongside.
        let mut config: Config = serde_yaml::from_str(
            "\
version: 6
presets:
  - name: Codex (YOLO)
    alias: cxy
    kind: codex
    args:
      - --yolo
      - --no-alt-screen
      - --model
      - gpt-5
    resume: fresh
  - name: Claude Code (Auto)
    alias: cca
    kind: claude
    args:
      - --dangerously-skip-permissions
      - --model
      - opus
    resume: fresh
",
        )
        .expect("should deserialize");

        migrate_v6_to_v7(&mut config);

        assert!(
            config.presets.iter().any(|preset| preset.name == "Codex (YOLO)"),
            "customised YOLO preset should be preserved"
        );
        assert!(
            config.presets.iter().any(|preset| preset.name == "Codex"),
            "Codex replacement should be inserted"
        );
        assert!(
            config.presets.iter().any(|preset| preset.name == "Claude Code (Auto)"),
            "customised Claude Code (Auto) preset should be preserved"
        );
        assert!(
            config.presets.iter().any(|preset| preset.name == "Claude Code"),
            "Claude Code replacement should be inserted"
        );
    }

    #[test]
    fn migration_v6_to_v7_skips_replacement_when_customised_codex_keeps_the_name() {
        // User customised the plain "Codex" preset (extra args). It doesn't
        // match the default predicate, so it stays. Because a preset named
        // "Codex" already exists, the replacement is not inserted — we don't
        // want two presets sharing the same name in the menu.
        let mut config: Config = serde_yaml::from_str(
            "\
version: 6
presets:
  - name: Codex
    alias: cx
    kind: codex
    args:
      - --no-alt-screen
      - --model
      - gpt-5
    resume: last
",
        )
        .expect("should deserialize");

        migrate_v6_to_v7(&mut config);

        assert_eq!(
            config.presets.iter().filter(|preset| preset.name == "Codex").count(),
            1,
            "exactly one Codex preset should remain (the customised one)"
        );
        let codex = config
            .presets
            .iter()
            .find(|preset| preset.name == "Codex")
            .expect("codex preset");
        assert_eq!(codex.args.last().map(String::as_str), Some("gpt-5"));
    }

    #[test]
    fn migration_v7_to_v8_adds_missing_pi_preset() {
        let mut config: Config = serde_yaml::from_str(
            "\
version: 7
presets:
  - name: Shell
    alias: sh
    kind: shell
",
        )
        .expect("should deserialize");

        migrate_v7_to_v8(&mut config);

        let pi = config
            .presets
            .iter()
            .find(|preset| preset.kind == PanelKind::Pi)
            .expect("Pi preset");
        assert_eq!(pi.name, "Pi");
        assert_eq!(pi.alias.as_deref(), Some("pi"));
        assert_eq!(pi.command, None);
        assert!(pi.args.is_empty());
        assert_eq!(pi.resume, PanelResume::Fresh);
    }

    #[test]
    fn migration_v7_to_v8_does_not_duplicate_existing_pi_preset() {
        for existing in [
            "\
version: 7
presets:
  - name: Pi
    alias: custom-pi
    kind: shell
",
            "\
version: 7
presets:
  - name: Custom Pi
    alias: pi
    kind: shell
",
            "\
version: 7
presets:
  - name: Custom Agent
    alias: custom
    kind: pi
    resume: last
",
        ] {
            let mut config: Config = serde_yaml::from_str(existing).expect("should deserialize");

            migrate_v7_to_v8(&mut config);

            assert_eq!(config.presets.len(), 1);
        }
    }

    #[test]
    fn migration_v8_to_v9_adds_missing_grok_preset() {
        let mut config: Config = serde_yaml::from_str(
            "\
version: 8
presets:
  - name: Shell
    alias: sh
    kind: shell
",
        )
        .expect("should deserialize");

        migrate_v8_to_v9(&mut config);

        let grok = config
            .presets
            .iter()
            .find(|preset| preset.kind == PanelKind::Grok)
            .expect("Grok preset");
        assert_eq!(grok.name, "Grok");
        assert_eq!(grok.alias.as_deref(), Some("gb"));
        assert_eq!(grok.command, None);
        assert!(grok.args.is_empty());
        assert_eq!(grok.resume, PanelResume::Fresh);
    }

    #[test]
    fn migration_v8_to_v9_does_not_duplicate_existing_grok_preset() {
        for existing in [
            "\
version: 8
presets:
  - name: Grok
    alias: custom-gb
    kind: shell
",
            "\
version: 8
presets:
  - name: My Grok
    alias: gb
    kind: shell
",
            "\
version: 8
presets:
  - name: Custom Agent
    alias: custom
    kind: grok
    resume: last
",
        ] {
            let mut config: Config = serde_yaml::from_str(existing).expect("should deserialize");

            migrate_v8_to_v9(&mut config);

            assert_eq!(config.presets.len(), 1);
        }
    }

    #[test]
    fn migration_v9_to_v10_adds_missing_browser_preset() {
        let mut config: Config = serde_yaml::from_str(
            "\
version: 9
presets:
  - name: Shell
    alias: sh
    kind: shell
",
        )
        .expect("should deserialize");

        migrate_v9_to_v10(&mut config);

        let browser = config
            .presets
            .iter()
            .find(|preset| preset.kind == PanelKind::Browser)
            .expect("Browser preset");
        assert_eq!(browser.name, "Browser");
        assert_eq!(browser.alias.as_deref(), Some("web"));
        assert_eq!(browser.resume, PanelResume::Fresh);
    }

    #[test]
    fn migration_v9_to_v10_preserves_browser_conflicts() {
        for existing in [
            "\
version: 9
presets:
  - name: Browser
    alias: custom-web
    kind: shell
",
            "\
version: 9
presets:
  - name: My Browser
    alias: web
    kind: shell
",
            "\
version: 9
presets:
  - name: Custom Browser
    alias: custom
    kind: browser
",
        ] {
            let mut config: Config = serde_yaml::from_str(existing).expect("should deserialize");

            migrate_v9_to_v10(&mut config);

            assert_eq!(config.presets.len(), 1);
        }
    }

    #[test]
    fn migration_from_v6_lands_on_codex_preset() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("config.yaml");
        let v6_yaml = "\
version: 6
presets:
  - name: Codex (YOLO)
    alias: cxy
    kind: codex
    args:
      - --yolo
      - --no-alt-screen
    resume: fresh
";
        std::fs::write(&path, v6_yaml).expect("write");

        let mut config: Config = serde_yaml::from_str(v6_yaml).expect("should deserialize");
        let migrated = migrate_in_memory(&mut config).expect("should succeed");
        Config::save(&path, &config).expect("save");

        assert!(migrated);
        assert_eq!(config.version, CURRENT_CONFIG_VERSION);
        assert!(!config.presets.iter().any(|preset| preset.name == "Codex (YOLO)"));
        let codex = config
            .presets
            .iter()
            .find(|preset| preset.name == "Codex")
            .expect("codex preset");
        assert_eq!(codex.args, ["--approve-for-me", "--no-alt-screen"]);
        assert_eq!(codex.alias.as_deref(), Some("cx"));
    }

    #[test]
    fn v11_to_v12_adds_agy_preset_and_retires_gemini() {
        let yaml = "\
version: 11
presets:
  - name: Shell
    alias: sh
    kind: shell
  - name: Gemini CLI
    alias: gm
    kind: gemini
";
        let mut config = Config::from_yaml(yaml).expect("retired gemini preset is scrubbed on load");
        assert_eq!(config.presets.len(), 1);

        let migrated = migrate_in_memory(&mut config).expect("v11 -> v12 migration");

        assert!(migrated);
        assert_eq!(config.version, CURRENT_CONFIG_VERSION);
        let agy = config
            .presets
            .iter()
            .find(|preset| preset.kind == PanelKind::Agy)
            .expect("agy preset added");
        assert_eq!(agy.name, "Agy");
        assert_eq!(agy.alias.as_deref(), Some("ag"));
        assert_eq!(agy.resume, PanelResume::Fresh);
        assert_eq!(agy.args, vec!["--mode".to_string(), "auto".to_string()]);
    }

    #[test]
    fn v11_to_v12_skips_agy_when_name_alias_or_kind_exists() {
        for existing in [
            "\
version: 11
presets:
  - name: Agy
    alias: custom-ag
    kind: shell
",
            "\
version: 11
presets:
  - name: My Agy
    alias: ag
    kind: shell
",
            "\
version: 11
presets:
  - name: Custom Agy
    alias: custom
    kind: agy
",
        ] {
            let mut config: Config = serde_yaml::from_str(existing).expect("should deserialize");

            migrate_v11_to_v12(&mut config);

            assert_eq!(config.presets.len(), 1);
        }
    }

    #[test]
    fn v12_to_v13_upgrades_custom_agy_command_preset_to_agent_kind() {
        let yaml = "\
version: 12
presets:
  - name: Shell
    alias: sh
    kind: shell
  - name: Antigravity
    alias: ag
    kind: command
    command: /home/peters/.local/bin/agy
    args:
      - --model
      - pro
    resume: fresh
";
        let mut config: Config = serde_yaml::from_str(yaml).expect("should deserialize");

        let migrated = migrate_in_memory(&mut config).expect("v12 -> v13 migration");

        assert!(migrated);
        assert_eq!(config.version, CURRENT_CONFIG_VERSION);
        assert_eq!(config.presets.len(), 2);
        let agy = &config.presets[1];
        assert_eq!(agy.name, "Antigravity");
        assert_eq!(agy.alias.as_deref(), Some("ag"));
        assert_eq!(agy.kind, PanelKind::Agy);
        assert_eq!(agy.command.as_deref(), Some("/home/peters/.local/bin/agy"));
        assert_eq!(agy.args, vec!["--model".to_string(), "pro".to_string()]);
        assert_eq!(agy.resume, PanelResume::Fresh);
    }

    #[test]
    fn v11_to_v13_upgrades_custom_agy_command_blocked_in_v12() {
        let yaml = "\
version: 11
presets:
  - name: Antigravity
    alias: ag
    kind: command
    command: agy
";
        let mut config: Config = serde_yaml::from_str(yaml).expect("should deserialize");

        let migrated = migrate_in_memory(&mut config).expect("v11 -> v13 migration");

        assert!(migrated);
        assert_eq!(config.version, CURRENT_CONFIG_VERSION);
        assert_eq!(config.presets.len(), 1);
        assert_eq!(config.presets[0].kind, PanelKind::Agy);
        assert_eq!(config.presets[0].name, "Antigravity");
        assert_eq!(config.presets[0].alias.as_deref(), Some("ag"));
    }

    #[test]
    fn v12_to_v13_adds_agy_without_alias_when_unrelated_preset_owns_ag() {
        let yaml = "\
version: 12
presets:
  - name: Silver Searcher
    alias: ag
    kind: command
    command: /usr/bin/ag
";
        let mut config: Config = serde_yaml::from_str(yaml).expect("should deserialize");

        migrate_v12_to_v13(&mut config);

        assert_eq!(config.presets.len(), 2);
        assert_eq!(config.presets[0].kind, PanelKind::Command);
        assert_eq!(config.presets[0].alias.as_deref(), Some("ag"));
        let agy = &config.presets[1];
        assert_eq!(agy.kind, PanelKind::Agy);
        assert_eq!(agy.name, "Agy");
        assert_eq!(agy.alias, None);
        assert_eq!(agy.resume, PanelResume::Fresh);
        assert_eq!(agy.args, vec!["--mode".to_string(), "auto".to_string()]);
    }

    #[test]
    fn v12_to_v13_ignores_non_agy_commands_and_respects_deleted_agy() {
        let yaml = "\
version: 12
presets:
  - name: Dir
    kind: command
    command: /usr/local/bin/agy/
  - name: Helper
    kind: command
    command: agy-helper
";
        let mut config: Config = serde_yaml::from_str(yaml).expect("should deserialize");

        migrate_v12_to_v13(&mut config);

        assert_eq!(config.presets.len(), 2);
        assert_eq!(config.presets[0].kind, PanelKind::Command);
        assert_eq!(config.presets[1].kind, PanelKind::Command);
    }

    #[test]
    fn v12_to_v13_preserves_existing_agy_preset_or_windows_binary_upgrade() {
        let existing_agy = "\
version: 12
presets:
  - name: Custom Agy
    alias: custom
    kind: agy
";
        let mut config: Config = serde_yaml::from_str(existing_agy).expect("should deserialize");
        migrate_v12_to_v13(&mut config);
        assert_eq!(config.presets.len(), 1);
        assert_eq!(config.presets[0].name, "Custom Agy");

        let windows_cmd = "\
version: 12
presets:
  - name: Antigravity
    kind: command
    command: C:\\Tools\\agy.exe
";
        let mut win_config: Config = serde_yaml::from_str(windows_cmd).expect("should deserialize");
        migrate_v12_to_v13(&mut win_config);
        assert_eq!(win_config.presets.len(), 1);
        assert_eq!(win_config.presets[0].kind, PanelKind::Agy);
    }

    #[test]
    fn v13_to_v14_enables_untouched_sync_store_and_preserves_configured_or_v14_opt_out() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("config.yaml");
        let mut v13 = Config {
            version: 13,
            ..Config::default()
        };
        v13.sync.enabled = false;
        Config::save(&path, &v13).expect("save v13 store");

        let upgraded = Config::load(Some(&path)).expect("load and migrate v13 store");
        assert_eq!(upgraded.version, CURRENT_CONFIG_VERSION);
        assert!(upgraded.sync.enabled);
        let persisted = crate::config_store::ConfigStore::resolve(&path)
            .load()
            .expect("open store")
            .expect("persisted store");
        assert_eq!(persisted.config.version, CURRENT_CONFIG_VERSION);
        assert!(persisted.config.sync.enabled);

        let mut v14_opt_out = upgraded;
        v14_opt_out.sync.enabled = false;
        Config::save(&path, &v14_opt_out).expect("save v14 opt-out");
        let reloaded_v14 = Config::load(Some(&path)).expect("reload v14 store");
        assert_eq!(reloaded_v14.version, CURRENT_CONFIG_VERSION);
        assert!(!reloaded_v14.sync.enabled);

        let paused_path = dir.path().join("paused.yaml");
        let mut v13_paused = Config {
            version: 13,
            ..Config::default()
        };
        v13_paused.sync.enabled = false;
        v13_paused.sync.hub_url = "ws://127.0.0.1:8787/sync".to_string();
        Config::save(&paused_path, &v13_paused).expect("save v13 paused store");
        let reloaded_paused = Config::load(Some(&paused_path)).expect("load v13 paused store");
        assert_eq!(reloaded_paused.version, CURRENT_CONFIG_VERSION);
        assert!(!reloaded_paused.sync.enabled);
        assert_eq!(reloaded_paused.sync.hub_url, "ws://127.0.0.1:8787/sync");
    }

    #[test]
    fn v14_to_v15_adds_auto_mode_to_untouched_agy_and_preserves_custom_or_opt_out() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("config.yaml");
        let mut v14 = Config {
            version: 14,
            ..Config::default()
        };
        let agy = v14
            .presets
            .iter_mut()
            .find(|preset| preset.kind == PanelKind::Agy)
            .expect("default agy preset");
        agy.args.clear();
        Config::save(&path, &v14).expect("save v14 store");

        let upgraded = Config::load(Some(&path)).expect("load and migrate v14 store");
        assert_eq!(upgraded.version, CURRENT_CONFIG_VERSION);
        let upgraded_agy = upgraded
            .presets
            .iter()
            .find(|preset| preset.kind == PanelKind::Agy)
            .expect("upgraded agy preset");
        assert_eq!(upgraded_agy.args, vec!["--mode".to_string(), "auto".to_string()]);
        let persisted = crate::config_store::ConfigStore::resolve(&path)
            .load()
            .expect("open store")
            .expect("persisted store");
        assert_eq!(persisted.config.version, CURRENT_CONFIG_VERSION);
        let persisted_agy = persisted
            .config
            .presets
            .iter()
            .find(|preset| preset.kind == PanelKind::Agy)
            .expect("persisted agy preset");
        assert_eq!(persisted_agy.args, vec!["--mode".to_string(), "auto".to_string()]);

        let mut v15_opt_out = upgraded;
        let opt_out_agy = v15_opt_out
            .presets
            .iter_mut()
            .find(|preset| preset.kind == PanelKind::Agy)
            .expect("v15 agy preset");
        opt_out_agy.args.clear();
        Config::save(&path, &v15_opt_out).expect("save v15 opt-out");
        let reloaded_v15 = Config::load(Some(&path)).expect("reload v15 store");
        assert_eq!(reloaded_v15.version, CURRENT_CONFIG_VERSION);
        let reloaded_agy = reloaded_v15
            .presets
            .iter()
            .find(|preset| preset.kind == PanelKind::Agy)
            .expect("reloaded agy preset");
        assert!(reloaded_agy.args.is_empty());

        let yaml = "\
version: 14
presets:
  - name: Agy
    kind: agy
    resume: fresh
  - name: Agy
    alias: ag
    kind: agy
    args:
      - --mode
      - plan
    resume: fresh
  - name: Agy
    alias: ag
    kind: agy
    command: /usr/local/bin/agy
    resume: fresh
  - name: Custom Agy
    alias: ag
    kind: agy
    resume: fresh
  - name: Agy
    alias: custom-ag
    kind: agy
    resume: fresh
  - name: Agy
    alias: ag
    kind: agy
    resume: last
";
        let mut custom: Config = serde_yaml::from_str(yaml).expect("should deserialize");
        let migrated = migrate_in_memory(&mut custom).expect("v14 -> v15 migration");
        assert!(migrated);
        assert_eq!(custom.version, CURRENT_CONFIG_VERSION);
        assert_eq!(custom.presets[0].alias, None);
        assert_eq!(custom.presets[0].args, vec!["--mode".to_string(), "auto".to_string()]);
        assert_eq!(custom.presets[1].args, vec!["--mode".to_string(), "plan".to_string()]);
        assert!(custom.presets[2].args.is_empty());
        assert!(custom.presets[3].args.is_empty());
        assert!(custom.presets[4].args.is_empty());
        assert!(custom.presets[5].args.is_empty());
    }
}
