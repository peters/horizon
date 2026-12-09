use std::path::Path;

use super::{
    MAX_REGISTERED_MACHINES, MachineCostInput, MachineFacts, RegisteredMachine, RegisteredMachinePatch,
    format_idle_millis, format_uptime_millis, load_registered_machines, local_midnight_millis,
    merge_registered_machine, parse_hourly_rate, parse_registered_machines, posix_quote, remove_registered_machine,
    save_registered_machines, summarize_machines_cost, upsert_registered_machine, upsert_registered_machine_patch,
    validate_local_ssh_path, validate_machine_name, validate_remote_folder, validate_session_name, validate_ssh_host,
    validate_ssh_user,
};

fn sample_machine(name: &str, host: &str) -> RegisteredMachine {
    RegisteredMachine {
        name: name.to_owned(),
        host: host.to_owned(),
        user: Some("root".to_owned()),
        port: Some(22022),
        identity_file: Some("~/.ssh/horizon-machine-gpu-box".to_owned()),
        known_hosts_file: Some("~/.ssh/horizon-machine-gpu-box.known_hosts".to_owned()),
        folder: Some("/workspace/app".to_owned()),
        provider: Some("RunPod".to_owned()),
        size: Some("NVIDIA A40".to_owned()),
        place: Some("EU-SE-1".to_owned()),
        price_per_hour: Some("$0.59/h".to_owned()),
        task: None,
        started_at_millis: None,
    }
}

#[test]
fn parses_valid_list_and_builds_isolated_ssh_connection() {
    let machines = parse_registered_machines(
        br#"[
          {
            "name": "gpu-box",
            "host": "203.0.113.42",
            "user": "root",
            "port": 22022,
            "identity_file": "~/.ssh/horizon-machine-gpu-box",
            "known_hosts_file": "~/.ssh/horizon-machine-gpu-box.known_hosts",
            "folder": "/workspace/app",
            "provider": "RunPod",
            "size": "NVIDIA A40",
            "place": "EU-SE-1",
            "price_per_hour": "0.40 USD"
          }
        ]"#,
    )
    .expect("valid machines.json");

    assert_eq!(machines.len(), 1);
    let machine = &machines[0];
    let conn = machine.to_ssh_connection(Some(Path::new("/tmp/home")));
    assert_eq!(conn.host, "203.0.113.42");
    assert_eq!(conn.user.as_deref(), Some("root"));
    assert_eq!(conn.port, Some(22022));
    assert_eq!(
        conn.identity_file.as_deref(),
        Some("/tmp/home/.ssh/horizon-machine-gpu-box")
    );
    assert_eq!(
        conn.extra_args,
        vec![
            "-o",
            "IdentitiesOnly=yes",
            "-o",
            "IdentityAgent=none",
            "-o",
            "UserKnownHostsFile=/tmp/home/.ssh/horizon-machine-gpu-box.known_hosts",
        ]
    );
    assert_eq!(
        machine.display_tags(),
        vec!["RunPod", "NVIDIA A40", "EU-SE-1", "0.40 USD/h"]
    );
}

#[test]
fn rejects_option_injection_whitespace_control_chars_and_duplicates() {
    assert!(validate_machine_name("-bad").is_err());
    assert!(validate_machine_name("bad name").is_err());
    assert!(validate_ssh_host("-oProxyCommand=evil").is_err());
    assert!(validate_ssh_host("user@host").is_err());
    assert!(validate_ssh_host("host%n").is_err());
    assert!(validate_ssh_host("host name").is_err());
    assert!(validate_ssh_user("-oEvil").is_err());
    assert!(validate_ssh_user("root@evil").is_err());
    assert!(validate_local_ssh_path("relative/key", "identity_file").is_err());
    assert!(validate_local_ssh_path("/tmp/key with space", "identity_file").is_err());
    assert!(validate_local_ssh_path("/tmp/../etc/passwd", "identity_file").is_err());
    assert!(validate_remote_folder("relative/dir").is_err());
    assert!(validate_remote_folder("-oEvil").is_err());
    assert!(validate_remote_folder("/tmp/line\nbreak").is_err());
    assert!(validate_session_name("-s").is_err());
    assert!(validate_session_name("UpperCase").is_err());

    let dup = br#"[{"name":"a","host":"1.2.3.4"},{"name":"A","host":"1.2.3.5"}]"#;
    assert!(parse_registered_machines(dup).is_err());

    let unknown_field = br#"[{"name":"a","host":"1.2.3.4","proxy_command":"evil"}]"#;
    assert!(parse_registered_machines(unknown_field).is_err());
}

#[test]
fn posix_quote_escapes_embedded_single_quotes() {
    assert_eq!(posix_quote("/workspace/my 'dir'"), "'/workspace/my '\\''dir'\\'''");
}

#[test]
fn machine_facts_formats_second_line_and_price() {
    let full = MachineFacts {
        provider: Some("RunPod".into()),
        size: Some("NVIDIA A40".into()),
        place: Some("EU-SE-1".into()),
        price_per_hour: Some("$0.59/h".into()),
        task: None,
        started_at_millis: None,
    };
    assert_eq!(full.second_line("127.0.0.1"), "NVIDIA A40 \u{00b7} EU-SE-1");
    assert_eq!(full.price_label().as_deref(), Some("$0.59/h"));
    assert_eq!(full.status_badge(1_750_000_000_000).as_deref(), Some("$0.59/h"));

    let tasked = MachineFacts {
        task: Some("PR 6: uptime".into()),
        started_at_millis: Some(1_750_000_000_000 - 24 * 60_000),
        ..full
    };
    assert_eq!(tasked.second_line("127.0.0.1"), "PR 6: uptime \u{00b7} NVIDIA A40");
    assert_eq!(tasked.spec_line("127.0.0.1"), "NVIDIA A40 \u{00b7} EU-SE-1");
    assert_eq!(
        tasked.status_badge(1_750_000_000_000).as_deref(),
        Some("24m \u{00b7} $0.24")
    );
    assert_eq!(format_uptime_millis(-500), "<1m");
    assert_eq!(format_uptime_millis(59_999), "<1m");
    assert_eq!(format_uptime_millis(60_000), "1m");
    assert_eq!(format_uptime_millis(72 * 60_000), "1h 12m");
    assert_eq!(format_uptime_millis(120 * 60_000), "2h");
    assert_eq!(format_uptime_millis((24 + 3) * 60 * 60_000), "1d 3h");
    assert_eq!(parse_hourly_rate("$0.59/h"), Some(("$", 0.59)));
    assert_eq!(parse_hourly_rate("€0.42/hr"), Some(("€", 0.42)));
    assert_eq!(parse_hourly_rate("0.59"), Some(("", 0.59)));
    assert_eq!(parse_hourly_rate("-$0.59/h"), None);
    assert_eq!(parse_hourly_rate("free"), None);

    let size_only = MachineFacts {
        size: Some("cx22".into()),
        price_per_hour: Some("$0.01".into()),
        ..MachineFacts::default()
    };
    assert_eq!(size_only.second_line("127.0.0.1"), "cx22");
    assert_eq!(size_only.price_label().as_deref(), Some("$0.01/h"));

    let provider_only = MachineFacts {
        provider: Some("Hetzner".into()),
        ..MachineFacts::default()
    };
    assert_eq!(provider_only.second_line("10.0.0.2"), "Hetzner");

    let empty = MachineFacts::default();
    assert_eq!(empty.second_line("10.0.0.2"), "10.0.0.2");
    assert_eq!(empty.price_label(), None);
}

#[test]
fn upsert_save_and_remove_roundtrip_and_enforce_validators() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("nested").join("machines.json");

    // Remove on missing file/parent creates nothing and reports removed = false.
    let (removed, list) = remove_registered_machine(&path, "gpu-box").expect("remove missing");
    assert!(!removed);
    assert!(list.is_empty());
    assert!(!path.exists());

    // Upsert creates private parent and 0600 machines.json.
    let first = sample_machine("gpu-box", "203.0.113.10");
    let saved = upsert_registered_machine(&path, first.clone()).expect("upsert first");
    assert_eq!(saved, vec![first.clone()]);
    assert_eq!(load_registered_machines(&path).expect("reload"), saved);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let file_mode = std::fs::metadata(&path).expect("meta").permissions().mode() & 0o777;
        let dir_mode = std::fs::metadata(path.parent().expect("parent"))
            .expect("dir meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(file_mode, 0o600);
        assert_eq!(dir_mode, 0o700);
    }

    // Case-insensitive upsert updates in place instead of creating duplicates.
    let mut updated = first;
    updated.name = "GPU-BOX".to_owned();
    updated.host = "203.0.113.11".to_owned();
    updated.place = Some("  US-TX-3  ".to_owned());
    let after_update = upsert_registered_machine(&path, updated).expect("upsert update");
    assert_eq!(after_update.len(), 1);
    assert_eq!(after_update[0].name, "GPU-BOX");
    assert_eq!(after_update[0].host, "203.0.113.11");
    assert_eq!(after_update[0].place.as_deref(), Some("US-TX-3"));

    // Invalid inputs are rejected without altering the file.
    let mut bad_port = sample_machine("bad-port", "127.0.0.1");
    bad_port.port = Some(0);
    assert!(upsert_registered_machine(&path, bad_port).is_err());
    assert!(remove_registered_machine(&path, "-bad").is_err());

    let duplicate_list = vec![
        sample_machine("box-a", "127.0.0.1"),
        sample_machine("BOX-A", "127.0.0.2"),
    ];
    assert!(save_registered_machines(&path, &duplicate_list).is_err());

    // Add second machine, remove first, verify second survives.
    let second = sample_machine("build-1", "203.0.113.12");
    let both = upsert_registered_machine(&path, second.clone()).expect("upsert second");
    assert_eq!(both.len(), 2);

    let (removed_first, remaining) = remove_registered_machine(&path, "gpu-box").expect("remove first");
    assert!(removed_first);
    assert_eq!(remaining, vec![second]);

    let (removed_again, remaining_again) = remove_registered_machine(&path, "gpu-box").expect("remove absent");
    assert!(!removed_again);
    assert_eq!(remaining_again.len(), 1);
}

#[test]
fn rejects_exceeding_max_registered_machines_and_max_file_bytes() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("machines.json");

    let max_list: Vec<RegisteredMachine> = (0..MAX_REGISTERED_MACHINES)
        .map(|i| RegisteredMachine {
            name: format!("box-{i}"),
            host: "127.0.0.1".to_owned(),
            user: None,
            port: None,
            identity_file: None,
            known_hosts_file: None,
            folder: None,
            provider: None,
            size: None,
            place: None,
            price_per_hour: None,
            task: None,
            started_at_millis: None,
        })
        .collect();
    save_registered_machines(&path, &max_list).expect("exactly MAX_REGISTERED_MACHINES");

    let extra = RegisteredMachine {
        name: "box-overflow".to_owned(),
        host: "127.0.0.1".to_owned(),
        user: None,
        port: None,
        identity_file: None,
        known_hosts_file: None,
        folder: None,
        provider: None,
        size: None,
        place: None,
        price_per_hour: None,
        task: None,
        started_at_millis: None,
    };
    assert!(upsert_registered_machine(&path, extra).is_err());

    // 64 entries with maximum-length fields exceed MAX_MACHINES_FILE_BYTES.
    let long_path = format!("/{}", "a".repeat(500));
    let bloated: Vec<RegisteredMachine> = (0..MAX_REGISTERED_MACHINES)
        .map(|i| RegisteredMachine {
            name: format!("big-{i}"),
            host: "127.0.0.1".to_owned(),
            user: Some("root".to_owned()),
            port: Some(22),
            identity_file: Some(long_path.clone()),
            known_hosts_file: Some(long_path.clone()),
            folder: Some(long_path.clone()),
            provider: Some("Provider".to_owned()),
            size: Some("Size".to_owned()),
            place: Some("Place".to_owned()),
            price_per_hour: Some("$1.00/h".to_owned()),
            task: None,
            started_at_millis: None,
        })
        .collect();
    assert!(save_registered_machines(&path, &bloated).is_err());
}

#[test]
fn concurrent_upserts_serialize_without_losing_entries() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("machines.json");

    let handles: Vec<_> = (0..8)
        .map(|index| {
            let path = path.clone();
            std::thread::spawn(move || {
                upsert_registered_machine(&path, sample_machine(&format!("worker-{index}"), "127.0.0.1"))
                    .expect("concurrent upsert");
            })
        })
        .collect();
    for handle in handles {
        handle.join().expect("worker joined");
    }

    let machines = load_registered_machines(&path).expect("reload after concurrent upserts");
    assert_eq!(machines.len(), 8);
}

#[cfg(unix)]
#[test]
fn load_and_write_enforce_private_regular_file_without_symlinks() {
    use std::os::unix::fs::PermissionsExt as _;

    let temp = tempfile::tempdir().expect("tempdir");
    let missing = temp.path().join("machines.json");
    assert!(load_registered_machines(&missing).expect("missing is empty").is_empty());

    let file = temp.path().join("machines.json");
    std::fs::write(&file, br#"[{"name":"box-1","host":"127.0.0.1"}]"#).expect("write");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).expect("chmod 644");
    assert!(
        load_registered_machines(&file).is_err(),
        "0644 must be rejected on load"
    );
    assert!(
        save_registered_machines(&file, &[sample_machine("box-1", "127.0.0.1")]).is_err(),
        "0644 target must be rejected on save"
    );
    assert!(
        upsert_registered_machine(&file, sample_machine("box-2", "127.0.0.1")).is_err(),
        "0644 target must be rejected on upsert"
    );

    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).expect("chmod 600");
    assert_eq!(load_registered_machines(&file).expect("0600 accepted").len(), 1);

    let link = temp.path().join("link.json");
    std::os::unix::fs::symlink(&file, &link).expect("symlink");
    assert!(load_registered_machines(&link).is_err(), "symlink rejected on load");
    assert!(
        save_registered_machines(&link, &[sample_machine("box-1", "127.0.0.1")]).is_err(),
        "symlink rejected on save"
    );
    assert!(
        upsert_registered_machine(&link, sample_machine("box-2", "127.0.0.1")).is_err(),
        "symlink rejected on upsert"
    );

    // Symlinked parent directory must be refused on both load and write.
    let real_dir = temp.path().join("real-dir");
    std::fs::create_dir(&real_dir).expect("real dir");
    let linked_dir = temp.path().join("linked-dir");
    std::os::unix::fs::symlink(&real_dir, &linked_dir).expect("symlink dir");
    let through_link = linked_dir.join("machines.json");
    assert!(load_registered_machines(&through_link).is_err());
    assert!(save_registered_machines(&through_link, &[]).is_err());
    assert!(upsert_registered_machine(&through_link, sample_machine("box-3", "127.0.0.1")).is_err());
}

#[test]
fn patch_upsert_preserves_omitted_fields_and_updates_specified_fields() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("machines.json");

    let (inserted, list) = upsert_registered_machine_patch(
        &path,
        &RegisteredMachinePatch {
            name: "gpu-box".to_owned(),
            host: "203.0.113.10".to_owned(),
            user: Some("root".to_owned()),
            port: Some(22022),
            identity_file: Some("~/.ssh/horizon-machine-gpu-box".to_owned()),
            known_hosts_file: Some("~/.ssh/horizon-machine-gpu-box.known_hosts".to_owned()),
            folder: Some(String::new()),
            provider: Some("RunPod".to_owned()),
            size: Some("NVIDIA A40".to_owned()),
            place: Some("EU-SE-1".to_owned()),
            price_per_hour: Some("$0.59/h".to_owned()),
            task: Some("Run CI suite".to_owned()),
            started_at_millis: None,
        },
    )
    .expect("initial patch insert");
    assert_eq!(inserted.folder, None);
    assert_eq!(inserted.task.as_deref(), Some("Run CI suite"));
    let auto_started = inserted.started_at_millis.expect("auto-stamped started_at_millis");
    assert!(auto_started > 0);
    assert_eq!(list.len(), 1);

    let (updated, after_partial) = upsert_registered_machine_patch(
        &path,
        &RegisteredMachinePatch {
            name: "GPU-BOX".to_owned(),
            host: "203.0.113.11".to_owned(),
            user: None,
            port: None,
            identity_file: None,
            known_hosts_file: None,
            folder: Some("/workspace/repo".to_owned()),
            provider: None,
            size: None,
            place: None,
            price_per_hour: None,
            task: None,
            started_at_millis: None,
        },
    )
    .expect("partial update");
    assert_eq!(after_partial.len(), 1);
    assert_eq!(updated.name, "GPU-BOX");
    assert_eq!(updated.host, "203.0.113.11");
    assert_eq!(updated.user.as_deref(), Some("root"));
    assert_eq!(updated.port, Some(22022));
    assert_eq!(updated.identity_file.as_deref(), Some("~/.ssh/horizon-machine-gpu-box"));
    assert_eq!(
        updated.known_hosts_file.as_deref(),
        Some("~/.ssh/horizon-machine-gpu-box.known_hosts")
    );
    assert_eq!(updated.folder.as_deref(), Some("/workspace/repo"));
    assert_eq!(updated.provider.as_deref(), Some("RunPod"));
    assert_eq!(updated.size.as_deref(), Some("NVIDIA A40"));
    assert_eq!(updated.place.as_deref(), Some("EU-SE-1"));
    assert_eq!(updated.price_per_hour.as_deref(), Some("$0.59/h"));
    assert_eq!(updated.task.as_deref(), Some("Run CI suite"));
    assert_eq!(updated.started_at_millis, Some(auto_started));
}

#[test]
fn patch_upsert_clears_empty_strings_and_rejects_invalid_values() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("machines.json");
    let mut seeded = sample_machine("gpu-box", "203.0.113.11");
    seeded.task = Some("Build release".to_owned());
    seeded.started_at_millis = Some(1_750_000_000_000);
    upsert_registered_machine(&path, seeded).expect("seed");

    let (cleared, _) = upsert_registered_machine_patch(
        &path,
        &RegisteredMachinePatch {
            name: "gpu-box".to_owned(),
            host: "203.0.113.11".to_owned(),
            user: Some(String::new()),
            port: None,
            identity_file: Some(String::new()),
            known_hosts_file: Some(String::new()),
            folder: Some(String::new()),
            provider: Some(String::new()),
            size: Some(String::new()),
            place: Some(String::new()),
            price_per_hour: Some(String::new()),
            task: Some(String::new()),
            started_at_millis: Some(0),
        },
    )
    .expect("clear optional fields");
    assert_eq!(cleared.user, None);
    assert_eq!(cleared.port, Some(22022));
    assert_eq!(cleared.identity_file, None);
    assert_eq!(cleared.known_hosts_file, None);
    assert_eq!(cleared.folder, None);
    assert_eq!(cleared.provider, None);
    assert_eq!(cleared.size, None);
    assert_eq!(cleared.place, None);
    assert_eq!(cleared.price_per_hour, None);
    assert_eq!(cleared.task, None);
    assert_eq!(cleared.started_at_millis, None);
    assert_eq!(
        load_registered_machines(&path).expect("reload cleared"),
        vec![cleared.clone()]
    );

    assert!(
        merge_registered_machine(
            Some(&cleared),
            &RegisteredMachinePatch {
                name: "gpu-box".to_owned(),
                host: "203.0.113.11".to_owned(),
                provider: Some("   ".to_owned()),
                ..RegisteredMachinePatch::default()
            },
        )
        .is_err()
    );
    assert!(
        upsert_registered_machine_patch(
            &path,
            &RegisteredMachinePatch {
                name: "gpu-box".to_owned(),
                host: "203.0.113.11".to_owned(),
                port: Some(0),
                ..RegisteredMachinePatch::default()
            },
        )
        .is_err()
    );
    assert!(
        upsert_registered_machine_patch(
            &path,
            &RegisteredMachinePatch {
                name: "gpu-box".to_owned(),
                host: "203.0.113.11".to_owned(),
                started_at_millis: Some(-1),
                ..RegisteredMachinePatch::default()
            },
        )
        .is_err()
    );
}

#[test]
fn summarizes_total_hourly_rate_and_today_cost_across_rates_and_midnight() {
    const HOUR_MS: i64 = 3_600_000;
    let midnight = 1_764_979_200_000_i64; // 2025-12-06 00:00:00 UTC
    let now = midnight + 3 * HOUR_MS; // 03:00 local

    // "$0.69/h" started 2h after midnight -> 1h today ($0.69)
    // "0.09" started 5h before midnight -> clamped to midnight, 3h today ($0.27)
    // missing rates without a start time and unparsable rates are ignored.
    let inputs = [
        MachineCostInput {
            price_per_hour: Some("$0.69/h"),
            started_at_millis: Some(midnight + 2 * HOUR_MS),
        },
        MachineCostInput {
            price_per_hour: Some("0.09"),
            started_at_millis: Some(midnight - 5 * HOUR_MS),
        },
        MachineCostInput {
            price_per_hour: None,
            started_at_millis: None,
        },
        MachineCostInput {
            price_per_hour: Some("free"),
            started_at_millis: Some(midnight),
        },
        MachineCostInput {
            price_per_hour: Some("-1.50/h"),
            started_at_millis: Some(midnight),
        },
    ];

    let summary = summarize_machines_cost(&inputs, now, midnight).expect("summary");
    assert_eq!(summary.groups.len(), 1);
    assert_eq!(summary.groups[0].currency_prefix, "$");
    assert_eq!(summary.groups[0].machine_count, 2);
    assert!((summary.groups[0].hourly_rate - 0.78).abs() < 1e-9);
    let today = summary.groups[0].today_cost.expect("today cost");
    assert!((today - 0.96).abs() < 1e-9);
    assert!(summary.has_today_cost());
    assert_eq!(summary.format_label(), "$0.78/h \u{00b7} $0.96 today");

    // When no priced machine has a start time, omit the today part.
    let no_start = [
        MachineCostInput {
            price_per_hour: Some("$0.69/h"),
            started_at_millis: None,
        },
        MachineCostInput {
            price_per_hour: Some("0.09"),
            started_at_millis: None,
        },
    ];
    let rate_only = summarize_machines_cost(&no_start, now, midnight).expect("rate only");
    assert!(!rate_only.has_today_cost());
    assert_eq!(rate_only.groups[0].today_cost, None);
    assert_eq!(rate_only.format_label(), "$0.78/h");

    // When no machine has a parsable rate and none runs without a price, return None.
    let unpriced = [
        MachineCostInput {
            price_per_hour: None,
            started_at_millis: None,
        },
        MachineCostInput {
            price_per_hour: Some("custom"),
            started_at_millis: Some(midnight),
        },
    ];
    assert_eq!(summarize_machines_cost(&unpriced, now, midnight), None);
}

#[test]
fn marks_totals_as_partial_when_running_machines_have_no_price() {
    const HOUR_MS: i64 = 3_600_000;
    let midnight = 1_764_979_200_000_i64;
    let now = midnight + 2 * HOUR_MS;

    // One priced pod and two running pods without a price (one empty string).
    // A machine without a start time (an own PC) and a deliberate unparsable
    // label do not count as unpriced.
    let partial = [
        MachineCostInput {
            price_per_hour: Some("0.24"),
            started_at_millis: Some(midnight),
        },
        MachineCostInput {
            price_per_hour: None,
            started_at_millis: Some(midnight),
        },
        MachineCostInput {
            price_per_hour: Some(" "),
            started_at_millis: Some(midnight + HOUR_MS),
        },
        MachineCostInput {
            price_per_hour: None,
            started_at_millis: None,
        },
        MachineCostInput {
            price_per_hour: Some("free"),
            started_at_millis: Some(midnight),
        },
    ];
    let summary = summarize_machines_cost(&partial, now, midnight).expect("partial summary");
    assert_eq!(summary.unpriced_count, 2);
    assert_eq!(summary.groups.len(), 1);
    assert_eq!(summary.groups[0].machine_count, 1);
    assert_eq!(summary.format_label(), "0.24/h + ? \u{00b7} 0.48 + ? today");
    assert_eq!(
        summary.unpriced_note().as_deref(),
        Some("2 running machines have no price")
    );

    // Only unpriced running machines: the rate is unknown, not absent.
    let only_unpriced = [MachineCostInput {
        price_per_hour: None,
        started_at_millis: Some(midnight),
    }];
    let unknown = summarize_machines_cost(&only_unpriced, now, midnight).expect("unknown summary");
    assert!(unknown.groups.is_empty());
    assert!(!unknown.has_today_cost());
    assert_eq!(unknown.format_label(), "?/h");
    assert_eq!(
        unknown.unpriced_note().as_deref(),
        Some("1 running machine has no price")
    );

    // An unpaid own machine with a task gets an automatic start time. Its
    // "free" label keeps it out of the unpriced count, so the label stays plain.
    let free_own_machine = [
        MachineCostInput {
            price_per_hour: Some("$0.25/h"),
            started_at_millis: Some(midnight),
        },
        MachineCostInput {
            price_per_hour: Some("free"),
            started_at_millis: Some(midnight + HOUR_MS),
        },
    ];
    let with_free = summarize_machines_cost(&free_own_machine, now, midnight).expect("free summary");
    assert_eq!(with_free.unpriced_count, 0);
    assert_eq!(with_free.format_label(), "$0.25/h \u{00b7} $0.50 today");
    assert_eq!(with_free.unpriced_note(), None);

    // Every running machine priced: no unknown term and no note.
    let priced = [MachineCostInput {
        price_per_hour: Some("$0.25/h"),
        started_at_millis: None,
    }];
    let complete = summarize_machines_cost(&priced, now, midnight).expect("complete summary");
    assert_eq!(complete.unpriced_count, 0);
    assert_eq!(complete.format_label(), "$0.25/h");
    assert_eq!(complete.unpriced_note(), None);
}

#[test]
fn summarizes_mixed_currencies_and_empty_prefix_grouping() {
    const HOUR_MS: i64 = 3_600_000;
    let midnight = 1_764_979_200_000_i64;
    let now = midnight + 2 * HOUR_MS;

    // Mixed prefixes (€0.42/hr + $0.69/h): separate groups, ordered by count then prefix text.
    let mixed = [
        MachineCostInput {
            price_per_hour: Some("\u{20ac}0.42/hr"),
            started_at_millis: Some(midnight),
        },
        MachineCostInput {
            price_per_hour: Some("$0.69/h"),
            started_at_millis: Some(midnight),
        },
    ];
    let mixed_summary = summarize_machines_cost(&mixed, now, midnight).expect("mixed summary");
    assert_eq!(mixed_summary.groups.len(), 2);
    assert_eq!(mixed_summary.groups[0].currency_prefix, "$");
    assert_eq!(mixed_summary.groups[1].currency_prefix, "\u{20ac}");
    assert_eq!(
        mixed_summary.format_label(),
        "$0.69/h + \u{20ac}0.42/h \u{00b7} $1.38 + \u{20ac}0.84 today"
    );

    // Most machines first: two € machines come before one $ machine.
    let euro_majority = [
        MachineCostInput {
            price_per_hour: Some("$0.69/h"),
            started_at_millis: Some(midnight + HOUR_MS),
        },
        MachineCostInput {
            price_per_hour: Some("\u{20ac}0.42/hr"),
            started_at_millis: Some(midnight + HOUR_MS),
        },
        MachineCostInput {
            price_per_hour: Some("\u{20ac}0.18/h"),
            started_at_millis: Some(midnight + HOUR_MS),
        },
    ];
    let majority_summary = summarize_machines_cost(&euro_majority, now, midnight).expect("majority summary");
    assert_eq!(majority_summary.groups.len(), 2);
    assert_eq!(majority_summary.groups[0].currency_prefix, "\u{20ac}");
    assert_eq!(majority_summary.groups[0].machine_count, 2);
    assert_eq!(majority_summary.groups[1].currency_prefix, "$");
    assert_eq!(majority_summary.groups[1].machine_count, 1);
    assert_eq!(
        majority_summary.format_label(),
        "\u{20ac}0.60/h + $0.69/h \u{00b7} \u{20ac}0.60 + $0.69 today"
    );

    // Empty prefix with one other prefix joins that prefix's group.
    let empty_with_one = [
        MachineCostInput {
            price_per_hour: Some("\u{20ac}0.42/hr"),
            started_at_millis: Some(midnight + HOUR_MS),
        },
        MachineCostInput {
            price_per_hour: Some("0.08/h"),
            started_at_millis: Some(midnight + HOUR_MS),
        },
    ];
    let joined = summarize_machines_cost(&empty_with_one, now, midnight).expect("joined summary");
    assert_eq!(joined.groups.len(), 1);
    assert_eq!(joined.groups[0].currency_prefix, "\u{20ac}");
    assert_eq!(joined.groups[0].machine_count, 2);
    assert_eq!(joined.format_label(), "\u{20ac}0.50/h \u{00b7} \u{20ac}0.50 today");

    // Empty prefix with two other prefixes forms its own unprefixed group.
    let empty_with_two = [
        MachineCostInput {
            price_per_hour: Some("\u{20ac}0.42/hr"),
            started_at_millis: Some(midnight + HOUR_MS),
        },
        MachineCostInput {
            price_per_hour: Some("$0.69/h"),
            started_at_millis: Some(midnight + HOUR_MS),
        },
        MachineCostInput {
            price_per_hour: Some("0.10"),
            started_at_millis: Some(midnight + HOUR_MS),
        },
    ];
    let three_groups = summarize_machines_cost(&empty_with_two, now, midnight).expect("three groups");
    assert_eq!(three_groups.groups.len(), 3);
    assert_eq!(three_groups.groups[0].currency_prefix, "");
    assert_eq!(three_groups.groups[1].currency_prefix, "$");
    assert_eq!(three_groups.groups[2].currency_prefix, "\u{20ac}");
    assert_eq!(
        three_groups.format_label(),
        "0.10/h + $0.69/h + \u{20ac}0.42/h \u{00b7} 0.10 + $0.69 + \u{20ac}0.42 today"
    );

    // Only empty prefixes also stay unprefixed.
    let only_empty = [
        MachineCostInput {
            price_per_hour: Some("0.50"),
            started_at_millis: None,
        },
        MachineCostInput {
            price_per_hour: Some("0.25/h"),
            started_at_millis: None,
        },
    ];
    let unprefixed = summarize_machines_cost(&only_empty, now, midnight).expect("unprefixed");
    assert_eq!(unprefixed.groups.len(), 1);
    assert_eq!(unprefixed.groups[0].currency_prefix, "");
    assert_eq!(unprefixed.format_label(), "0.75/h");
}

#[test]
fn computes_local_midnight_across_utc_offsets_and_formats_idle_durations() {
    const HOUR_MS: i64 = 3_600_000;
    let utc_midnight = 1_764_979_200_000_i64; // 00:00 UTC

    assert_eq!(local_midnight_millis(utc_midnight + 2 * HOUR_MS, 0), utc_midnight);
    // At 23:30 UTC in UTC+1 (00:30 local next day), local midnight is 23:00 UTC.
    assert_eq!(
        local_midnight_millis(utc_midnight - 30 * 60_000, 3_600),
        utc_midnight - HOUR_MS
    );
    // At 01:00 UTC in UTC-5 (20:00 local previous day), local midnight is 05:00 UTC previous day.
    assert_eq!(
        local_midnight_millis(utc_midnight + HOUR_MS, -5 * 3_600),
        utc_midnight - 19 * HOUR_MS
    );

    assert_eq!(format_idle_millis(-10), "Idle <1m");
    assert_eq!(format_idle_millis(30_000), "Idle <1m");
    assert_eq!(format_idle_millis(24 * 60_000), "Idle 24 m");
    assert_eq!(format_idle_millis(3 * HOUR_MS + 20 * 60_000), "Idle 3 h");
    assert_eq!(format_idle_millis(48 * HOUR_MS), "Idle 2 d");
}
