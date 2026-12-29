use super::{ephemeral, find_text, window_frame};
use crate::app::test_support::test_app_with_startup;

#[test]
fn startup_choices_belong_to_this_device_only() {
    use super::super::menu::{HOME_SECTIONS, SECTIONS, SettingsTab, section_matches_query};

    for (name, expected) in [
        ("Start maximized", SettingsTab::General),
        ("tidy startup", SettingsTab::Workspaces),
        ("Organize workspaces on session load", SettingsTab::Workspaces),
    ] {
        let local: Vec<_> = SECTIONS
            .iter()
            .filter(|section| section_matches_query(section, name, false))
            .map(|section| section.tab)
            .collect();
        assert_eq!(local, [expected], "{name}");
        assert!(
            !HOME_SECTIONS
                .iter()
                .any(|section| section_matches_query(section, name, false))
        );
    }
}

#[test]
fn search_filter_matches_labels_and_keywords_case_insensitively() {
    use super::super::menu::{SECTIONS, SettingsTab, section_matches_query};

    let matching = |q: &str| -> Vec<SettingsTab> {
        SECTIONS
            .iter()
            .filter(|section| section_matches_query(section, q, false))
            .map(|section| section.tab)
            .collect()
    };
    let matching_with_conversation = |q: &str| -> Vec<SettingsTab> {
        SECTIONS
            .iter()
            .filter(|section| section_matches_query(section, q, true))
            .map(|section| section.tab)
            .collect()
    };

    assert_eq!(matching("").len(), SECTIONS.len());
    assert_eq!(matching("   ").len(), SECTIONS.len());
    assert_eq!(matching("TMUX"), vec![SettingsTab::Agents]);
    assert_eq!(
        matching("minimap"),
        vec![SettingsTab::Workspaces, SettingsTab::Shortcuts]
    );
    // The names of the rows find their section.
    assert_eq!(
        matching("network"),
        vec![SettingsTab::RemoteBrowsers, SettingsTab::Developer]
    );
    assert_eq!(matching("Simulate network"), vec![SettingsTab::Developer]);
    assert_eq!(matching("Browser network routes"), vec![SettingsTab::RemoteBrowsers]);
    assert_eq!(matching("Desktop notifications"), vec![SettingsTab::General]);
    assert_eq!(matching("When the window is closed"), vec![SettingsTab::General]);
    assert_eq!(matching("Watch remote tmux sessions"), vec![SettingsTab::Agents]);
    assert_eq!(matching("Keep agent programs running"), vec![SettingsTab::Agents]);
    assert_eq!(
        matching("Restart agent panels after an agent update"),
        vec![SettingsTab::Agents]
    );
    assert_eq!(
        matching("Conversation view for agent panels"),
        vec![SettingsTab::Agents]
    );
    assert_eq!(matching("Toggle Conversation View"), Vec::<SettingsTab>::new());
    assert_eq!(
        matching_with_conversation("Toggle Conversation View"),
        vec![SettingsTab::Shortcuts]
    );
    assert_eq!(matching("conversation view"), vec![SettingsTab::Agents]);
    assert_eq!(
        matching_with_conversation("conversation view"),
        vec![SettingsTab::Shortcuts, SettingsTab::Agents]
    );
    assert_eq!(matching("Accordion sidebar"), vec![SettingsTab::Workspaces]);
    assert_eq!(matching("Reset all settings to defaults"), vec![SettingsTab::Advanced]);
    assert_eq!(matching("Named secrets"), vec![SettingsTab::Secrets]);
    assert_eq!(matching("Add a secret"), vec![SettingsTab::Secrets]);
    assert_eq!(matching("No value on this computer"), vec![SettingsTab::Secrets]);
    assert_eq!(matching("Panel presets"), vec![SettingsTab::Presets]);
    assert_eq!(matching("New preset"), vec![SettingsTab::Presets]);
    assert_eq!(matching("VNC address"), vec![SettingsTab::Presets]);
    assert_eq!(matching("Built in"), vec![SettingsTab::Shortcuts]);
    assert_eq!(matching("Not editable"), vec![SettingsTab::Shortcuts]);
    assert_eq!(matching("Reconnect SSH"), vec![SettingsTab::Shortcuts]);
    assert_eq!(
        matching("Tidy Workspaces"),
        vec![SettingsTab::Workspaces, SettingsTab::Shortcuts]
    );
    assert_eq!(
        matching("Command Palette"),
        vec![SettingsTab::Shortcuts, SettingsTab::Presets]
    );
    assert_eq!(matching("YAML"), vec![SettingsTab::Advanced]);
    assert_eq!(matching("apple tv"), vec![SettingsTab::RemoteDevices]);
    assert_eq!(matching("remote desktop"), vec![SettingsTab::RemoteDesktop]);
    assert_eq!(matching("QR code"), vec![SettingsTab::RemoteDesktop]);
    assert_eq!(matching("Paired devices"), vec![SettingsTab::RemoteDevices]);
    assert_eq!(matching("Forget pairing"), vec![SettingsTab::RemoteDevices]);
    assert_eq!(matching("remote browsers"), vec![SettingsTab::RemoteBrowsers]);
    assert_eq!(matching("Credential stores"), vec![SettingsTab::RemoteBrowsers]);
    assert_eq!(matching("OS credential store"), vec![SettingsTab::RemoteBrowsers]);
    assert_eq!(matching("Session-only values"), vec![SettingsTab::RemoteBrowsers]);
    assert_eq!(matching("Portable profile"), vec![SettingsTab::RemoteBrowsers]);
    assert_eq!(matching("Remote allocations"), vec![SettingsTab::RemoteBrowsers]);
    assert_eq!(matching("Shared provider usage"), vec![SettingsTab::RemoteBrowsers]);
    assert_eq!(matching("Add route"), vec![SettingsTab::RemoteBrowsers]);
    assert_eq!(matching("Remote Devices"), vec![SettingsTab::RemoteDevices]);
    assert!(matching("nonexistent-xyz").is_empty());

    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    app.toggle_settings();
    if let Some(editor) = app.settings.as_mut() {
        editor.search_query = "nonexistent-xyz".to_string();
    }
    let _ = window_frame(&ctx, &mut app, [1440.0, 900.0], Vec::new());
    let output = window_frame(&ctx, &mut app, [1440.0, 900.0], Vec::new());
    assert!(
        find_text(&output, "No setting matches that search.").is_some(),
        "empty search result shows the empty-state message"
    );
    assert!(
        find_text(&output, "APP").is_none(),
        "group labels hide while a search query is active"
    );
}

#[test]
fn search_filter_matches_wide_terminal_keywords_only_when_conversation_view_on() {
    use super::super::menu::{SECTIONS, SettingsTab, section_matches_query};

    let matching = |q: &str, conversation_view: bool| -> Vec<SettingsTab> {
        SECTIONS
            .iter()
            .filter(|section| section_matches_query(section, q, conversation_view))
            .map(|section| section.tab)
            .collect()
    };

    for keyword in ["wide", "columns", "scaled", "Keep a wide terminal in agent panels"] {
        assert!(
            !matching(keyword, false).contains(&SettingsTab::Agents),
            "keyword {keyword:?} must not match Agents while conversation_view is off"
        );
        assert!(
            matching(keyword, true).contains(&SettingsTab::Agents),
            "keyword {keyword:?} must match Agents when conversation_view is on"
        );
    }
    for keyword in ["terminal", "width"] {
        assert!(
            matching(keyword, true).contains(&SettingsTab::Agents),
            "keyword {keyword:?} must match Agents when conversation_view is on"
        );
    }
}
