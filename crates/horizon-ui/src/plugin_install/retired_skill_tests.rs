use std::path::Path;

use super::{
    AgentHomes, AgentMcpEntry, AgentPluginHostLease, HorizonHome, RETIRED_APP_TESTING_SKILL, RETIRED_CLOUD_SKILL,
    RETIRED_OFFLOAD_SKILL, RETIRED_SPEECH_SKILL, RETIRED_STORIES_SKILL, install_agent_plugins_impl,
    mcp_skills::{validate_retired_cloud_skill, validate_retired_speech_skill, validate_retired_stories_skill},
    retired_cloud_skill_cleanup_dirs, retired_guarded_skill_cleanup_dirs, retired_speech_skill_cleanup_dirs,
    user_skill_cleanup_dirs, user_skill_lease_dirs,
};

fn write_skill(dir: &Path) {
    std::fs::create_dir_all(dir).expect("skill directory");
    std::fs::write(dir.join("SKILL.md"), "retired instructions").expect("skill file");
}

fn write_owned_cloud_skill(dir: &Path) {
    let skill = "# Horizon Cloud\n";
    let reference = "# Cloud Reference\n";
    std::fs::create_dir_all(dir.join("references")).expect("references directory");
    std::fs::write(dir.join("SKILL.md"), skill).expect("skill file");
    std::fs::write(dir.join("references/cloud.md"), reference).expect("reference file");
    let record = serde_json::json!({
        "version": 1,
        "files": {
            "SKILL.md": skill,
            "references/cloud.md": reference,
        },
        "pending": null
    });
    std::fs::write(dir.join(".horizon-owned.json"), record.to_string()).expect("ownership record");
}

fn homes<'a>(
    user: Option<&'a Path>,
    grok: Option<&'a Path>,
    codex: Option<&'a Path>,
    agy_config: Option<&'a Path>,
) -> AgentHomes<'a> {
    AgentHomes {
        user,
        grok,
        codex,
        agy_config,
    }
}

#[test]
fn retired_skill_is_cleanup_only_in_default_and_overridden_homes() {
    let temp = tempfile::tempdir().expect("temp directory");
    let home = temp.path().join("home");
    let custom = temp.path().join("custom");
    let custom_agy = temp.path().join("custom-agy");
    for (agent_homes, root) in [
        (homes(Some(&home), None, None, None), home.join(".codex")),
        (homes(Some(&home), None, None, None), home.join(".gemini/config")),
        (homes(Some(&home), None, Some(&custom), None), custom.clone()),
        (homes(None, None, Some(&custom), None), custom.clone()),
        (homes(None, None, None, Some(&custom_agy)), custom_agy.clone()),
    ] {
        let retired = root.join("skills").join(RETIRED_OFFLOAD_SKILL);
        let active = user_skill_lease_dirs(agent_homes.user, agent_homes.codex);
        let cleanup = user_skill_cleanup_dirs(agent_homes);
        assert!(cleanup.contains(&retired));
        assert!(!active.contains(&retired));
        write_skill(&retired);
        let stale = root.join("skills/.horizon-leases/horizon-offload/stale.live");
        std::fs::create_dir_all(stale.parent().expect("lease directory")).expect("stale lease directory");
        std::fs::write(&stale, "").expect("abandoned lease");
        let unrelated = root.join("skills/user-authored");
        write_skill(&unrelated);
        let mut lease = AgentPluginHostLease::acquire(temp.path().join("hosts/new")).expect("host lease");
        lease
            .bind_user_skills_with_cleanup(&active, &cleanup)
            .expect("skill leases");
        assert!(!retired.exists(), "abandoned skill is removed at startup");
        assert!(!stale.exists(), "stale lease is reclaimed");
        assert!(unrelated.join("SKILL.md").is_file());
        assert!(!lease.covers_skill_dir(&retired));
        drop(lease);
        assert!(!retired.exists());
    }
}

#[test]
fn retired_skill_cleanup_preserves_an_older_live_host() {
    let temp = tempfile::tempdir().expect("temp directory");
    let root = temp.path().join("custom");
    let retired = root.join("skills").join(RETIRED_OFFLOAD_SKILL);
    let mut old = AgentPluginHostLease::acquire(temp.path().join("hosts/old")).expect("old host");
    old.bind_user_skills(std::slice::from_ref(&retired))
        .expect("old skill lease");
    write_skill(&retired);
    let mut new = AgentPluginHostLease::acquire(temp.path().join("hosts/new")).expect("new host");
    let cleanup = user_skill_cleanup_dirs(homes(None, None, Some(&root), None));
    new.bind_user_skills_with_cleanup(&[], &cleanup).expect("cleanup lease");
    assert!(retired.join("SKILL.md").is_file());
    drop(new);
    assert!(retired.join("SKILL.md").is_file());
    drop(old);
    assert!(!retired.exists());
}

#[test]
fn retired_skill_is_removed_when_the_older_host_exits_before_the_cleanup_host() {
    let temp = tempfile::tempdir().expect("temp directory");
    let root = temp.path().join("custom");
    let retired = root.join("skills").join(RETIRED_OFFLOAD_SKILL);
    let mut old = AgentPluginHostLease::acquire(temp.path().join("hosts/old")).expect("old host");
    old.bind_user_skills(std::slice::from_ref(&retired))
        .expect("old skill lease");
    write_skill(&retired);
    let mut new = AgentPluginHostLease::acquire(temp.path().join("hosts/new")).expect("new host");
    let cleanup = user_skill_cleanup_dirs(homes(None, None, Some(&root), None));
    new.bind_user_skills_with_cleanup(&[], &cleanup).expect("cleanup lease");
    assert!(retired.join("SKILL.md").is_file());
    drop(old);
    assert!(
        !retired.exists(),
        "the last installing host leaving removes the retired copy while the cleanup host runs on"
    );
    drop(new);
}

#[test]
fn retired_app_testing_skill_is_cleaned_from_codex_grok_and_agy_homes() {
    let temp = tempfile::tempdir().expect("temp directory");
    let home = temp.path().join("home");
    let custom_codex = temp.path().join("codex-custom");
    let custom_grok = temp.path().join("grok-custom");
    let custom_agy = temp.path().join("agy-custom");
    for (agent_homes, expected_roots) in [
        (
            homes(Some(&home), None, None, None),
            vec![home.join(".codex"), home.join(".grok"), home.join(".gemini/config")],
        ),
        (
            homes(Some(&home), Some(&custom_grok), Some(&custom_codex), Some(&custom_agy)),
            vec![custom_codex.clone(), custom_grok.clone(), custom_agy.clone()],
        ),
    ] {
        let active = user_skill_lease_dirs(agent_homes.user, agent_homes.codex);
        let cleanup = user_skill_cleanup_dirs(agent_homes);
        for root in &expected_roots {
            let retired = root.join("skills").join(RETIRED_APP_TESTING_SKILL);
            assert!(cleanup.contains(&retired));
            assert!(!active.contains(&retired));
            write_skill(&retired);
            assert!(
                !cleanup.contains(&root.join("skills").join(RETIRED_CLOUD_SKILL)),
                "horizon-cloud must not be on the unguarded cleanup list"
            );
            assert!(
                !cleanup.contains(&root.join("skills").join(RETIRED_SPEECH_SKILL)),
                "horizon-speech must not be on the unguarded cleanup list"
            );
        }
        let mut lease = AgentPluginHostLease::acquire(temp.path().join("hosts/retired-cleanup")).expect("host lease");
        lease
            .bind_user_skills_with_cleanup(&active, &cleanup)
            .expect("skill leases");
        for root in &expected_roots {
            let retired = root.join("skills").join(RETIRED_APP_TESTING_SKILL);
            assert!(
                !retired.exists(),
                "retired {RETIRED_APP_TESTING_SKILL} skill is removed at startup"
            );
        }
        drop(lease);
    }
}

#[test]
fn retired_cloud_skill_removes_unmodified_horizon_owned_copies_only() {
    let temp = tempfile::tempdir().expect("temp directory");
    let home = temp.path().join("home");
    let custom_codex = temp.path().join("codex-custom");
    let custom_grok = temp.path().join("grok-custom");
    let custom_agy = temp.path().join("agy-custom");
    for (agent_homes, expected_roots) in [
        (
            homes(Some(&home), None, None, None),
            vec![home.join(".codex"), home.join(".grok"), home.join(".gemini/config")],
        ),
        (
            homes(Some(&home), Some(&custom_grok), Some(&custom_codex), Some(&custom_agy)),
            vec![custom_codex.clone(), custom_grok.clone(), custom_agy.clone()],
        ),
    ] {
        let guarded = retired_cloud_skill_cleanup_dirs(agent_homes);
        for root in &expected_roots {
            let retired = root.join("skills").join(RETIRED_CLOUD_SKILL);
            assert!(guarded.contains(&retired));
            write_owned_cloud_skill(&retired);
        }
        let mut lease =
            AgentPluginHostLease::acquire(temp.path().join("hosts/retired-cloud-owned")).expect("host lease");
        lease
            .bind_guarded_cleanup_skills(&guarded, validate_retired_cloud_skill)
            .expect("guarded cleanup leases");
        for root in &expected_roots {
            let retired = root.join("skills").join(RETIRED_CLOUD_SKILL);
            assert!(
                !retired.exists(),
                "unmodified Horizon-owned horizon-cloud skill is removed at startup"
            );
        }
        drop(lease);
    }
}

#[test]
fn retired_cloud_skill_preserves_user_authored_modified_and_symlinked_copies() {
    let temp = tempfile::tempdir().expect("temp directory");

    // 1. User-authored horizon-cloud directory (no ownership record, custom content).
    let authored_root = temp.path().join("authored-codex");
    let authored_dir = authored_root.join("skills").join(RETIRED_CLOUD_SKILL);
    std::fs::create_dir_all(&authored_dir).expect("authored dir");
    std::fs::write(authored_dir.join("SKILL.md"), "my personal cloud notes").expect("authored skill");
    let guarded = retired_cloud_skill_cleanup_dirs(homes(None, None, Some(&authored_root), None));
    let mut lease = AgentPluginHostLease::acquire(temp.path().join("hosts/authored")).expect("host lease");
    lease
        .bind_guarded_cleanup_skills(&guarded, validate_retired_cloud_skill)
        .expect("guarded cleanup");
    assert_eq!(
        std::fs::read_to_string(authored_dir.join("SKILL.md")).expect("preserved at startup"),
        "my personal cloud notes"
    );
    drop(lease);
    assert_eq!(
        std::fs::read_to_string(authored_dir.join("SKILL.md")).expect("preserved after drop"),
        "my personal cloud notes"
    );

    // 2. User-edited SKILL.md inside a previously Horizon-owned directory.
    let edited_root = temp.path().join("edited-grok");
    let edited_dir = edited_root.join("skills").join(RETIRED_CLOUD_SKILL);
    write_owned_cloud_skill(&edited_dir);
    std::fs::write(edited_dir.join("SKILL.md"), "# User edited\n").expect("edited skill");
    let guarded = retired_cloud_skill_cleanup_dirs(homes(None, Some(&edited_root), None, None));
    let mut lease = AgentPluginHostLease::acquire(temp.path().join("hosts/edited")).expect("host lease");
    lease
        .bind_guarded_cleanup_skills(&guarded, validate_retired_cloud_skill)
        .expect("guarded cleanup");
    assert_eq!(
        std::fs::read_to_string(edited_dir.join("SKILL.md")).expect("edited preserved at startup"),
        "# User edited\n"
    );
    drop(lease);
    assert_eq!(
        std::fs::read_to_string(edited_dir.join("SKILL.md")).expect("edited preserved after drop"),
        "# User edited\n"
    );

    // 3. Extra user file inside a previously Horizon-owned directory.
    let extra_root = temp.path().join("extra-agy");
    let extra_dir = extra_root.join("skills").join(RETIRED_CLOUD_SKILL);
    write_owned_cloud_skill(&extra_dir);
    std::fs::write(extra_dir.join("notes.md"), "keep me").expect("extra file");
    let guarded = retired_cloud_skill_cleanup_dirs(homes(None, None, None, Some(&extra_root)));
    let mut lease = AgentPluginHostLease::acquire(temp.path().join("hosts/extra")).expect("host lease");
    lease
        .bind_guarded_cleanup_skills(&guarded, validate_retired_cloud_skill)
        .expect("guarded cleanup");
    assert!(extra_dir.join("notes.md").is_file());
    drop(lease);
    assert!(extra_dir.join("notes.md").is_file());

    // 4. Symlinked horizon-cloud directory must never be deleted or followed.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let sym_root = temp.path().join("sym-agy");
        let outside = temp.path().join("outside-cloud");
        write_owned_cloud_skill(&outside);
        let skills_dir = sym_root.join("skills");
        std::fs::create_dir_all(&skills_dir).expect("skills dir");
        let link = skills_dir.join(RETIRED_CLOUD_SKILL);
        symlink(&outside, &link).expect("symlink");
        let guarded = retired_cloud_skill_cleanup_dirs(homes(None, None, None, Some(&sym_root)));
        let mut lease = AgentPluginHostLease::acquire(temp.path().join("hosts/sym")).expect("host lease");
        lease
            .bind_guarded_cleanup_skills(&guarded, validate_retired_cloud_skill)
            .expect("guarded cleanup");
        assert!(std::fs::symlink_metadata(&link).is_ok());
        assert!(outside.join("SKILL.md").is_file());
        drop(lease);
        assert!(std::fs::symlink_metadata(&link).is_ok());
        assert!(outside.join("SKILL.md").is_file());
    }
}

#[test]
fn retired_cloud_skill_cleanup_respects_older_live_host_lease() {
    let temp = tempfile::tempdir().expect("temp directory");
    let root = temp.path().join("live-codex");
    let retired = root.join("skills").join(RETIRED_CLOUD_SKILL);
    let mut old = AgentPluginHostLease::acquire(temp.path().join("hosts/old-cloud")).expect("old host");
    old.bind_user_skills(std::slice::from_ref(&retired))
        .expect("old skill lease");
    write_owned_cloud_skill(&retired);
    let mut new = AgentPluginHostLease::acquire(temp.path().join("hosts/new-cloud")).expect("new host");
    let guarded = retired_cloud_skill_cleanup_dirs(homes(None, None, Some(&root), None));
    new.bind_guarded_cleanup_skills(&guarded, validate_retired_cloud_skill)
        .expect("guarded cleanup");
    assert!(retired.join("SKILL.md").is_file());
    drop(new);
    assert!(retired.join("SKILL.md").is_file());
    drop(old);
    assert!(!retired.exists());
}

fn write_owned_speech_skill(dir: &Path) {
    let skill = "# Horizon Speech\n";
    let script = "print('level')\n";
    std::fs::create_dir_all(dir).expect("speech skill directory");
    std::fs::write(dir.join("SKILL.md"), skill).expect("skill file");
    std::fs::write(dir.join("level.py"), script).expect("helper script");
    let record = serde_json::json!({
        "version": 1,
        "files": {
            "SKILL.md": skill,
            "level.py": script,
        },
        "pending": null
    });
    std::fs::write(dir.join(".horizon-owned.json"), record.to_string()).expect("ownership record");
}

#[test]
fn retired_speech_skill_removes_unmodified_horizon_owned_copies_only() {
    let temp = tempfile::tempdir().expect("temp directory");
    let home = temp.path().join("home");
    let custom_codex = temp.path().join("codex-custom");
    let custom_grok = temp.path().join("grok-custom");
    let custom_agy = temp.path().join("agy-custom");
    for (agent_homes, expected_roots) in [
        (
            homes(Some(&home), None, None, None),
            vec![home.join(".codex"), home.join(".grok"), home.join(".gemini/config")],
        ),
        (
            homes(Some(&home), Some(&custom_grok), Some(&custom_codex), Some(&custom_agy)),
            vec![custom_codex.clone(), custom_grok.clone(), custom_agy.clone()],
        ),
    ] {
        let guarded = retired_speech_skill_cleanup_dirs(agent_homes);
        for root in &expected_roots {
            let retired = root.join("skills").join(RETIRED_SPEECH_SKILL);
            assert!(guarded.contains(&retired));
            write_owned_speech_skill(&retired);
        }
        let mut lease =
            AgentPluginHostLease::acquire(temp.path().join("hosts/retired-speech-owned")).expect("host lease");
        lease
            .bind_guarded_cleanup_skills(&guarded, validate_retired_speech_skill)
            .expect("guarded cleanup leases");
        for root in &expected_roots {
            let retired = root.join("skills").join(RETIRED_SPEECH_SKILL);
            assert!(
                !retired.exists(),
                "unmodified Horizon-owned horizon-speech skill is removed at startup"
            );
        }
        drop(lease);
    }
}

#[test]
fn retired_speech_skill_preserves_user_authored_and_edited_copies() {
    let temp = tempfile::tempdir().expect("temp directory");

    let authored_root = temp.path().join("authored-agy");
    let authored_dir = authored_root.join("skills").join(RETIRED_SPEECH_SKILL);
    std::fs::create_dir_all(&authored_dir).expect("authored dir");
    std::fs::write(authored_dir.join("SKILL.md"), "my custom speech skill").expect("authored skill");
    let guarded = retired_speech_skill_cleanup_dirs(homes(None, None, None, Some(&authored_root)));
    let mut lease = AgentPluginHostLease::acquire(temp.path().join("hosts/speech-authored")).expect("host lease");
    lease
        .bind_guarded_cleanup_skills(&guarded, validate_retired_speech_skill)
        .expect("guarded cleanup");
    assert_eq!(
        std::fs::read_to_string(authored_dir.join("SKILL.md")).expect("preserved at startup"),
        "my custom speech skill"
    );
    drop(lease);
    assert_eq!(
        std::fs::read_to_string(authored_dir.join("SKILL.md")).expect("preserved after drop"),
        "my custom speech skill"
    );

    let edited_root = temp.path().join("edited-codex");
    let edited_dir = edited_root.join("skills").join(RETIRED_SPEECH_SKILL);
    write_owned_speech_skill(&edited_dir);
    std::fs::write(edited_dir.join("level.py"), "print('user edit')\n").expect("edited helper");
    let guarded = retired_speech_skill_cleanup_dirs(homes(None, None, Some(&edited_root), None));
    let mut lease = AgentPluginHostLease::acquire(temp.path().join("hosts/speech-edited")).expect("host lease");
    lease
        .bind_guarded_cleanup_skills(&guarded, validate_retired_speech_skill)
        .expect("guarded cleanup");
    assert_eq!(
        std::fs::read_to_string(edited_dir.join("level.py")).expect("edited preserved"),
        "print('user edit')\n"
    );
    drop(lease);
    assert_eq!(
        std::fs::read_to_string(edited_dir.join("level.py")).expect("edited preserved after drop"),
        "print('user edit')\n"
    );
}

fn write_owned_stories_skill(dir: &Path) {
    let skill = "# Horizon Stories\n";
    std::fs::create_dir_all(dir).expect("stories skill directory");
    std::fs::write(dir.join("SKILL.md"), skill).expect("skill file");
    let record = serde_json::json!({ "version": 1, "files": { "SKILL.md": skill }, "pending": null });
    std::fs::write(dir.join(".horizon-owned.json"), record.to_string()).expect("ownership record");
}

#[test]
fn retired_stories_skill_removes_owned_copies_and_keeps_edited_ones() {
    let temp = tempfile::tempdir().expect("temp directory");
    let home = temp.path().join("home");
    let guarded = retired_guarded_skill_cleanup_dirs(RETIRED_STORIES_SKILL, homes(Some(&home), None, None, None));
    let copies = [".codex", ".grok", ".gemini/config"].map(|root| home.join(root).join("skills/horizon-stories"));
    for copy in &copies {
        assert!(guarded.contains(copy));
        write_owned_stories_skill(copy);
    }
    let edited = &copies[0];
    std::fs::write(edited.join("SKILL.md"), "my own notes").expect("edited skill");
    let mut lease = AgentPluginHostLease::acquire(temp.path().join("hosts/retired-stories")).expect("host lease");
    lease
        .bind_guarded_cleanup_skills(&guarded, validate_retired_stories_skill)
        .expect("guarded cleanup leases");
    for copy in &copies[1..] {
        assert!(!copy.exists(), "an unmodified copy is removed at startup");
    }
    drop(lease);
    assert_eq!(
        std::fs::read_to_string(edited.join("SKILL.md")).expect("edited skill stays"),
        "my own notes"
    );
}

#[test]
fn retired_stories_skill_leaves_the_private_integration_folder() {
    let temp = tempfile::tempdir().expect("temp directory");
    let horizon_home = HorizonHome::from_root(temp.path().join(".horizon"));
    let copy = horizon_home.codex_integrations_dir().join(RETIRED_STORIES_SKILL);
    write_skill(&copy);
    let entry = AgentMcpEntry {
        command: Path::new("/opt/horizon"),
        browser_host: None,
    };
    install_agent_plugins_impl(
        &horizon_home,
        &horizon_home.claude_plugin_dir_for_host("host-a"),
        homes(Some(&temp.path().join("home")), None, None, None),
        entry,
        None,
    )
    .expect("install agent plugins");
    assert!(!copy.exists());
    assert!(horizon_home.codex_browser_skill_dir().join("SKILL.md").is_file());
}
