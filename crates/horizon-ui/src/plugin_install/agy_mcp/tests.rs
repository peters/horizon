use super::*;

#[test]
fn registration_creates_config_preserves_siblings_and_is_idempotent() {
    let config = tempfile::tempdir().expect("config dir");
    let path = config.path().join("mcp_config.json");
    let original = serde_json::json!({
        "theme": "dark",
        "mcpServers": {
            "gmail": {
                "command": "gmail-mcp",
                "args": ["--stdio"]
            },
            "nodkey": {
                "command": "nodkey",
                "args": ["mcp"]
            }
        }
    });
    fs::write(&path, serde_json::to_string_pretty(&original).expect("json")).expect("write original");

    assert!(register(config.path(), Path::new("/opt/horizon"), None).expect("register"));
    let registered = fs::read_to_string(&path).expect("registered");
    assert!(!register(config.path(), Path::new("/opt/horizon"), None).expect("idempotent"));
    assert_eq!(fs::read_to_string(&path).expect("unchanged"), registered);

    let parsed: Value = serde_json::from_str(&registered).expect("valid json");
    assert_eq!(parsed["theme"], serde_json::json!("dark"));
    assert_eq!(parsed["mcpServers"]["gmail"], original["mcpServers"]["gmail"]);
    assert_eq!(parsed["mcpServers"]["nodkey"], original["mcpServers"]["nodkey"]);
    assert_eq!(
        parsed["mcpServers"]["horizon-browser"],
        serde_json::json!({
            "command": "/opt/horizon",
            "args": ["--browser-mcp"]
        })
    );
}

#[test]
fn registration_upgrades_legacy_horizon_browser_mcp_connect_entry_in_place() {
    for (legacy_command, legacy_args) in [
        ("/home/tester/.cargo/bin/horizon-browser", vec!["mcp", "--connect"]),
        (
            "horizon-browser",
            vec!["mcp", "--connect", "--socket", "/tmp/horizon.sock"],
        ),
        ("/usr/local/bin/horizon", vec!["mcp"]),
    ] {
        let config = tempfile::tempdir().expect("config dir");
        let path = config.path().join("mcp_config.json");
        let original = serde_json::json!({
            "mcpServers": {
                "horizon-browser": {
                    "command": legacy_command,
                    "args": legacy_args,
                },
                "nodkey": {
                    "command": "nodkey",
                    "args": ["mcp"]
                }
            }
        });
        fs::write(&path, serde_json::to_string_pretty(&original).expect("json")).expect("write legacy");

        assert!(register(config.path(), Path::new("/opt/horizon"), None).expect("upgrade legacy"));
        let parsed: Value = serde_json::from_str(&fs::read_to_string(&path).expect("read")).expect("valid json");
        assert_eq!(
            parsed["mcpServers"]["horizon-browser"],
            serde_json::json!({
                "command": "/opt/horizon",
                "args": ["--browser-mcp"]
            }),
            "legacy {legacy_command} entry must upgrade to --browser-mcp"
        );
        assert_eq!(parsed["mcpServers"]["nodkey"], original["mcpServers"]["nodkey"]);
    }
}

#[test]
fn registration_updates_command_and_remote_browser_host_arguments() {
    let config = tempfile::tempdir().expect("config dir");
    let path = config.path().join("mcp_config.json");
    assert!(register(config.path(), Path::new("/opt/horizon-a"), None).expect("initial register"));

    let host = BrowserHostConfig {
        ssh_target: Some("browser-vm".to_string()),
        profile: Some("mail".to_string()),
    };
    assert!(register(config.path(), Path::new("/opt/horizon-b"), Some(&host)).expect("update command and host"));
    let parsed: Value = serde_json::from_str(&fs::read_to_string(&path).expect("read")).expect("valid json");
    assert_eq!(
        parsed["mcpServers"]["horizon-browser"],
        serde_json::json!({
            "command": "/opt/horizon-b",
            "args": ["--browser-mcp", "--remote", "browser-vm", "--profile", "mail"]
        })
    );

    assert!(register(config.path(), Path::new("/opt/horizon-b"), None).expect("return to local host"));
    let parsed: Value = serde_json::from_str(&fs::read_to_string(&path).expect("read")).expect("valid json");
    assert_eq!(
        parsed["mcpServers"]["horizon-browser"],
        serde_json::json!({
            "command": "/opt/horizon-b",
            "args": ["--browser-mcp"]
        })
    );
}

#[test]
fn registration_preserves_unmanaged_servers_and_invalid_json() {
    let unmanaged_cases = [
        (
            r#"{"mcpServers":{"horizon-browser":{"command":"custom-mcp","args":["--serve"]}}}"#,
            io::ErrorKind::AlreadyExists,
        ),
        (
            r#"{"mcpServers":{"horizon-browser":{"command":"/usr/bin/my-wrapper","args":["mcp","--connect"]}}}"#,
            io::ErrorKind::AlreadyExists,
        ),
        (
            r#"{"mcpServers":{"horizon-browser":{"command":"/usr/bin/horizon-browser","args":["serve"]}}}"#,
            io::ErrorKind::AlreadyExists,
        ),
        (
            r#"{"mcpServers":{"horizon-browser":{"url":"https://mcp.example.com/mcp"}}}"#,
            io::ErrorKind::AlreadyExists,
        ),
        (
            r#"{"mcpServers":{"horizon-browser":{"command":"/opt/horizon","args":["--browser-mcp"],"env":{"CUSTOM":"1"}}}}"#,
            io::ErrorKind::AlreadyExists,
        ),
        (
            r#"{"mcpServers":{"horizon-browser":{"command":"/opt/horizon","args":["--browser-mcp","--other"]}}}"#,
            io::ErrorKind::AlreadyExists,
        ),
        ("{invalid json", io::ErrorKind::InvalidData),
        ("[]", io::ErrorKind::InvalidData),
        (r#"{"mcpServers":false}"#, io::ErrorKind::InvalidData),
        (r#"{"mcpServers":[]}"#, io::ErrorKind::InvalidData),
    ];

    for (original, expected_kind) in unmanaged_cases {
        let config = tempfile::tempdir().expect("config dir");
        let path = config.path().join("mcp_config.json");
        fs::write(&path, original).expect("write fixture");
        let error = register(config.path(), Path::new("/opt/horizon"), None).expect_err("must refuse");
        assert_eq!(error.kind(), expected_kind, "{original}");
        assert_eq!(
            fs::read_to_string(&path).expect("preserved"),
            original,
            "existing file must stay byte-for-byte unchanged"
        );
    }
}

#[cfg(unix)]
#[test]
fn registration_preserves_permissions_and_refuses_symlinks() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let temp = tempfile::tempdir().expect("temp dir");
    let config_dir = temp.path().join("config");
    fs::create_dir_all(&config_dir).expect("config dir");
    let path = config_dir.join("mcp_config.json");
    fs::write(&path, "{}\n").expect("seed json");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).expect("permissions");

    assert!(register(&config_dir, Path::new("/opt/horizon"), None).expect("register"));
    assert_eq!(
        fs::metadata(&path).expect("metadata").permissions().mode() & 0o777,
        0o640
    );

    // Symlinked mcp_config.json must be refused without touching target.
    fs::remove_file(&path).expect("remove regular file");
    let target_file = temp.path().join("outside.json");
    fs::write(&target_file, "{\"keep\":true}\n").expect("target file");
    symlink(&target_file, &path).expect("symlink mcp_config.json");
    assert!(register(&config_dir, Path::new("/opt/horizon"), None).is_err());
    assert_eq!(
        fs::read_to_string(&target_file).expect("target unchanged"),
        "{\"keep\":true}\n"
    );

    // Symlinked <gemini_config> directory must be refused without creating lock or files in target.
    let outside_dir = temp.path().join("outside-config");
    fs::create_dir_all(&outside_dir).expect("outside dir");
    let symlink_config = temp.path().join("symlink-config");
    symlink(&outside_dir, &symlink_config).expect("symlink config dir");
    assert!(register(&symlink_config, Path::new("/opt/horizon"), None).is_err());
    assert!(!outside_dir.join(".mcp-config.lock").exists());
    assert!(!outside_dir.join("mcp_config.json").exists());
    assert!(!can_manage_skills_under(&symlink_config));
}

#[test]
fn registration_respects_the_mcp_config_lock() {
    let config = tempfile::tempdir().expect("config dir");
    let lock = fs::File::create(config.path().join(".mcp-config.lock")).expect("lock file");
    lock.lock().expect("hold lock");
    let error = register(config.path(), Path::new("/opt/horizon"), None).expect_err("busy lock");
    assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
    assert!(!config.path().join("mcp_config.json").exists());
    drop(lock);
    assert!(register(config.path(), Path::new("/opt/horizon"), None).expect("register after unlock"));
}

#[cfg(unix)]
fn assert_symlink_target_intact(link: &Path, target_skill_md: &Path, expected_body: &str) {
    assert!(
        fs::symlink_metadata(link)
            .expect("symlink metadata")
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        fs::read_to_string(target_skill_md).expect("external content"),
        expected_body
    );
}

fn assert_extra_skills_installed(skills_dir: &Path) {
    assert_eq!(
        fs::read_to_string(skills_dir.join("horizon-machines/SKILL.md")).expect("machines skill"),
        MACHINES_SKILL_FILES[0].content
    );
    assert!(skills_dir.join("horizon-machines/references/runpod.md").is_file());
    assert_eq!(
        fs::read_to_string(skills_dir.join("horizon-device/SKILL.md")).expect("device skill"),
        DEVICE_SKILL_FILES[0].content
    );
    assert_eq!(
        fs::read_to_string(skills_dir.join("horizon-cast/SKILL.md")).expect("cast skill"),
        CAST_SKILL_FILES[0].content
    );
    assert_eq!(
        fs::read_to_string(skills_dir.join("horizon-mobile/SKILL.md")).expect("mobile skill"),
        MOBILE_SKILL_FILES[0].content
    );
}

#[cfg(unix)]
#[test]
fn user_symlink_for_horizon_browser_skill_is_preserved_while_mcp_and_extra_skills_install() {
    use std::os::unix::fs::symlink;

    use super::super::{
        AgentHomes, AgentMcpEntry, AgentPluginHostLease, install_agent_plugins_impl, sync_leased_user_skills,
    };
    use horizon_core::HorizonHome;

    let temp = tempfile::tempdir().expect("temp dir");
    let horizon_home = HorizonHome::from_root(temp.path().join(".horizon"));
    let claude_plugin_dir = horizon_home.claude_plugin_dir_for_host("host-a");
    let user_home = temp.path().join("user-home");
    let agy_config = user_home.join(".gemini/config");
    let skills_dir = agy_config.join("skills");
    fs::create_dir_all(&skills_dir).expect("skills dir");

    let external_browser_skill = temp.path().join("external/claude-code/skills/horizon-browser");
    fs::create_dir_all(&external_browser_skill).expect("external skill dir");
    let external_md = external_browser_skill.join("SKILL.md");
    let expected_md = "# User symlinked browser skill\n";
    fs::write(&external_md, expected_md).expect("external skill");
    let browser_link = skills_dir.join(HORIZON_BROWSER_SKILL);
    symlink(&external_browser_skill, &browser_link).expect("user symlink");

    let legacy_config = serde_json::json!({
        "mcpServers": {
            "gmail": { "command": "gmail-mcp", "args": [] },
            "horizon-browser": {
                "command": "/home/user/.cargo/bin/horizon-browser",
                "args": ["mcp", "--connect"]
            }
        }
    });
    fs::write(
        agy_config.join("mcp_config.json"),
        serde_json::to_string_pretty(&legacy_config).expect("json"),
    )
    .expect("seed legacy mcp_config.json");

    let entry = AgentMcpEntry {
        command: Path::new("/opt/horizon"),
        browser_host: None,
    };
    let homes = AgentHomes {
        user: Some(&user_home),
        ..AgentHomes::default()
    };

    let mut lease = AgentPluginHostLease::acquire(horizon_home.agent_plugin_host_dir("host-a")).expect("host lease");
    lease.bind_agy(&agy_config, entry);
    sync_leased_user_skills(&lease, &horizon_home, &claude_plugin_dir, homes, entry);

    let parsed: Value =
        serde_json::from_str(&fs::read_to_string(agy_config.join("mcp_config.json")).expect("mcp_config"))
            .expect("valid json");
    assert_eq!(
        parsed["mcpServers"]["horizon-browser"],
        serde_json::json!({ "command": "/opt/horizon", "args": ["--browser-mcp"] })
    );
    assert_eq!(parsed["mcpServers"]["gmail"], legacy_config["mcpServers"]["gmail"]);
    assert_symlink_target_intact(&browser_link, &external_md, expected_md);
    assert!(!lease.covers_skill_dir(&browser_link));
    assert_extra_skills_installed(&skills_dir);

    drop(lease);
    assert_symlink_target_intact(&browser_link, &external_md, expected_md);
    assert!(!skills_dir.join("horizon-machines").exists());
    assert!(!skills_dir.join("horizon-device").exists());
    assert!(!skills_dir.join("horizon-cast").exists());
    assert!(!skills_dir.join("horizon-mobile").exists());

    install_agent_plugins_impl(&horizon_home, &claude_plugin_dir, homes, entry, None).expect("unleased sync");
    assert_symlink_target_intact(&browser_link, &external_md, expected_md);
    assert_extra_skills_installed(&skills_dir);
}

#[test]
fn agy_skills_survive_until_last_host_exits_and_preserve_later_user_edits() {
    use super::super::release_skill_roots;

    let config = tempfile::tempdir().expect("config dir");
    assert!(register(config.path(), Path::new("/opt/horizon"), None).expect("register"));

    let mut first = Vec::new();
    let mut second = Vec::new();
    bind_skills(&mut first, config.path(), OsStr::new("first"), true);
    bind_skills(&mut second, config.path(), OsStr::new("second"), true);
    assert_eq!(first.len(), 5);
    assert_eq!(second.len(), 5);

    // User edits horizon-device while Horizon is running.
    let edited = config.path().join("skills/horizon-device/SKILL.md");
    fs::write(&edited, "custom device instructions").expect("edit skill");

    release_skill_roots(&mut first);
    assert!(config.path().join("skills/horizon-machines/SKILL.md").is_file());
    assert!(config.path().join("skills/horizon-browser/SKILL.md").is_file());

    release_skill_roots(&mut second);
    assert!(!config.path().join("skills/horizon-machines").exists());
    assert!(!config.path().join("skills/horizon-browser").exists());
    assert!(!config.path().join("skills/horizon-cast").exists());
    assert!(!config.path().join("skills/horizon-mobile").exists());
    assert_eq!(
        fs::read_to_string(&edited).expect("edited skill preserved"),
        "custom device instructions"
    );
}

#[cfg(unix)]
#[test]
fn broken_skill_symlink_and_symlinked_skills_root_are_preserved() {
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir().expect("temp dir");
    let config = temp.path().join("config");
    fs::create_dir_all(config.join("skills")).expect("skills dir");
    let broken_link = config.join("skills").join(HORIZON_BROWSER_SKILL);
    symlink(temp.path().join("missing-target"), &broken_link).expect("broken symlink");

    assert!(register(&config, Path::new("/opt/horizon"), None).expect("register"));
    let mut leases = Vec::new();
    bind_skills(&mut leases, &config, OsStr::new("host"), true);
    assert_eq!(leases.len(), 4, "the four non-symlinked skills still lease");
    assert!(
        fs::symlink_metadata(&broken_link)
            .expect("broken symlink preserved")
            .file_type()
            .is_symlink()
    );
    super::super::release_skill_roots(&mut leases);
    assert!(
        fs::symlink_metadata(&broken_link)
            .expect("broken symlink preserved after drop")
            .file_type()
            .is_symlink()
    );

    // Symlinked <gemini_config>/skills directory must not be traversed.
    let outside_skills = temp.path().join("outside-skills");
    fs::create_dir_all(&outside_skills).expect("outside skills");
    let config_with_symlink_skills = temp.path().join("config-symlink-skills");
    fs::create_dir_all(&config_with_symlink_skills).expect("config dir");
    symlink(&outside_skills, config_with_symlink_skills.join("skills")).expect("symlink skills dir");
    assert!(!can_manage_skills_under(&config_with_symlink_skills));
    let mut blocked_leases = Vec::new();
    bind_skills(
        &mut blocked_leases,
        &config_with_symlink_skills,
        OsStr::new("host"),
        true,
    );
    assert_eq!(blocked_leases.len(), 0);
    assert!(!outside_skills.join(".horizon-leases").exists());
    assert!(!outside_skills.join(HORIZON_MACHINES_SKILL).exists());
}

#[test]
fn rejected_mcp_registration_skips_skill_install_and_preserves_user_skills() {
    use super::super::{AgentMcpEntry, AgentPluginHostLease};

    let temp = tempfile::tempdir().expect("temp dir");
    let config = temp.path().join("config");
    let user_skill = config.join("skills").join(HORIZON_MACHINES_SKILL);
    fs::create_dir_all(&user_skill).expect("user skill dir");
    fs::write(user_skill.join("SKILL.md"), "custom machines skill").expect("user skill");
    fs::write(
        config.join("mcp_config.json"),
        r#"{"mcpServers":{"horizon-browser":{"command":"third-party","args":[]}}}"#,
    )
    .expect("custom mcp server");

    let mut lease = AgentPluginHostLease::acquire(temp.path().join("hosts/host-a")).expect("host lease");
    lease.bind_agy(
        &config,
        AgentMcpEntry {
            command: Path::new("/opt/horizon"),
            browser_host: None,
        },
    );
    assert!(!lease.agy_mcp_bound);
    assert!(!config.join("skills").join(HORIZON_BROWSER_SKILL).exists());
    assert_eq!(
        fs::read_to_string(user_skill.join("SKILL.md")).expect("user skill preserved"),
        "custom machines skill"
    );
    drop(lease);
    assert_eq!(
        fs::read_to_string(user_skill.join("SKILL.md")).expect("user skill preserved after drop"),
        "custom machines skill"
    );
}
