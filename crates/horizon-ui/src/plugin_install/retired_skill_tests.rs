use std::path::Path;

use super::{
    AgentHomes, AgentPluginHostLease, RETIRED_APP_TESTING_SKILL, RETIRED_CLOUD_SKILL, RETIRED_OFFLOAD_SKILL,
    RETIRED_SPEECH_SKILL,
    mcp_skills::{validate_retired_cloud_skill, validate_retired_speech_skill},
    retired_cloud_skill_cleanup_dirs, retired_speech_skill_cleanup_dirs, user_skill_cleanup_dirs,
    user_skill_lease_dirs,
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

#[test]
fn retired_skill_is_cleanup_only_in_default_and_overridden_homes() {
    let temp = tempfile::tempdir().expect("temp directory");
    let home = temp.path().join("home");
    let custom = temp.path().join("custom");
    let custom_agy = temp.path().join("custom-agy");
    for (homes, root) in [
        (
            AgentHomes {
                user: Some(home.as_path()),
                ..AgentHomes::default()
            },
            home.join(".codex"),
        ),
        (
            AgentHomes {
                user: Some(home.as_path()),
                ..AgentHomes::default()
            },
            home.join(".gemini/config"),
        ),
        (
            AgentHomes {
                user: Some(home.as_path()),
                codex: Some(custom.as_path()),
                ..AgentHomes::default()
            },
            custom.clone(),
        ),
        (
            AgentHomes {
                codex: Some(custom.as_path()),
                ..AgentHomes::default()
            },
            custom.clone(),
        ),
        (
            AgentHomes {
                agy_config: Some(custom_agy.as_path()),
                ..AgentHomes::default()
            },
            custom_agy.clone(),
        ),
    ] {
        let retired = root.join("skills").join(RETIRED_OFFLOAD_SKILL);
        let active = user_skill_lease_dirs(homes.user, homes.codex);
        let cleanup = user_skill_cleanup_dirs(homes);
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
    let cleanup = user_skill_cleanup_dirs(AgentHomes {
        codex: Some(&root),
        ..AgentHomes::default()
    });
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
    let cleanup = user_skill_cleanup_dirs(AgentHomes {
        codex: Some(&root),
        ..AgentHomes::default()
    });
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
    for (homes, expected_roots) in [
        (
            AgentHomes {
                user: Some(home.as_path()),
                ..AgentHomes::default()
            },
            vec![home.join(".codex"), home.join(".grok"), home.join(".gemini/config")],
        ),
        (
            AgentHomes {
                user: Some(home.as_path()),
                grok: Some(custom_grok.as_path()),
                codex: Some(custom_codex.as_path()),
                agy_config: Some(custom_agy.as_path()),
            },
            vec![custom_codex.clone(), custom_grok.clone(), custom_agy.clone()],
        ),
    ] {
        let active = user_skill_lease_dirs(homes.user, homes.codex);
        let cleanup = user_skill_cleanup_dirs(homes);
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
    for (homes, expected_roots) in [
        (
            AgentHomes {
                user: Some(home.as_path()),
                ..AgentHomes::default()
            },
            vec![home.join(".codex"), home.join(".grok"), home.join(".gemini/config")],
        ),
        (
            AgentHomes {
                user: Some(home.as_path()),
                grok: Some(custom_grok.as_path()),
                codex: Some(custom_codex.as_path()),
                agy_config: Some(custom_agy.as_path()),
            },
            vec![custom_codex.clone(), custom_grok.clone(), custom_agy.clone()],
        ),
    ] {
        let guarded = retired_cloud_skill_cleanup_dirs(homes);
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
    let guarded = retired_cloud_skill_cleanup_dirs(AgentHomes {
        codex: Some(&authored_root),
        ..AgentHomes::default()
    });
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
    let guarded = retired_cloud_skill_cleanup_dirs(AgentHomes {
        grok: Some(&edited_root),
        ..AgentHomes::default()
    });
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
    let guarded = retired_cloud_skill_cleanup_dirs(AgentHomes {
        agy_config: Some(&extra_root),
        ..AgentHomes::default()
    });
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
        let guarded = retired_cloud_skill_cleanup_dirs(AgentHomes {
            agy_config: Some(&sym_root),
            ..AgentHomes::default()
        });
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
    let guarded = retired_cloud_skill_cleanup_dirs(AgentHomes {
        codex: Some(&root),
        ..AgentHomes::default()
    });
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
    for (homes, expected_roots) in [
        (
            AgentHomes {
                user: Some(home.as_path()),
                ..AgentHomes::default()
            },
            vec![home.join(".codex"), home.join(".grok"), home.join(".gemini/config")],
        ),
        (
            AgentHomes {
                user: Some(home.as_path()),
                grok: Some(custom_grok.as_path()),
                codex: Some(custom_codex.as_path()),
                agy_config: Some(custom_agy.as_path()),
            },
            vec![custom_codex.clone(), custom_grok.clone(), custom_agy.clone()],
        ),
    ] {
        let guarded = retired_speech_skill_cleanup_dirs(homes);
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
    let guarded = retired_speech_skill_cleanup_dirs(AgentHomes {
        agy_config: Some(&authored_root),
        ..AgentHomes::default()
    });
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
    let guarded = retired_speech_skill_cleanup_dirs(AgentHomes {
        codex: Some(&edited_root),
        ..AgentHomes::default()
    });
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
