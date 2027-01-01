use std::io;
use std::time::Duration;

use browserctl_control::manifest::AgentIdentity;

use super::{
    MAX_MACHINE_IPC_BYTES, MachineOperation, MachineOutcome, MachinePanelPreset, cancel_at, claim_at, complete_at,
    directory, enqueue_at, execute_machines_file_operation, has_pending_at, path, take_result_at,
};

#[test]
fn deserializes_operations_presets_and_rejects_unknown_fields() {
    let set: MachineOperation = serde_json::from_value(serde_json::json!({
        "operation": "set",
        "name": "gpu-box",
        "host": "203.0.113.42",
        "user": "root",
        "port": 22022,
        "provider": "RunPod",
        "size": "NVIDIA A40",
        "place": "EU-SE-1",
        "price_per_hour": "$0.59/h"
    }))
    .expect("valid set");
    assert_eq!(set.operation_name(), "set");
    assert!(set.validate().is_ok());

    let open: MachineOperation = serde_json::from_value(serde_json::json!({
        "operation": "open",
        "name": "gpu-box",
        "session": "hz-a1b2c3d4-1",
        "preset": "grok",
        "folder": "/workspace/sub",
        "place_workspace": true
    }))
    .expect("valid open");
    assert!(matches!(
        open,
        MachineOperation::Open {
            preset: Some(MachinePanelPreset::Grok),
            folder: Some(ref dir),
            place_workspace: Some(true),
            ..
        } if dir == "/workspace/sub"
    ));
    assert!(open.validate().is_ok());

    for (wire, expected) in [
        ("shell", MachinePanelPreset::Shell),
        ("claude", MachinePanelPreset::Claude),
        ("codex", MachinePanelPreset::Codex),
        ("agy", MachinePanelPreset::Agy),
        ("pi", MachinePanelPreset::Pi),
        ("grok", MachinePanelPreset::Grok),
    ] {
        let parsed: MachinePanelPreset = serde_json::from_value(wire.into()).expect("preset");
        assert_eq!(parsed, expected);
    }
    for removed in ["open_code", "kilo_code"] {
        assert!(
            serde_json::from_value::<MachinePanelPreset>(removed.into()).is_err(),
            "{removed} is no preset, and no other program starts for it"
        );
    }

    assert!(
        serde_json::from_value::<MachineOperation>(serde_json::json!({
            "operation": "set",
            "name": "gpu-box",
            "host": "127.0.0.1",
            "proxy_command": "evil"
        }))
        .is_err()
    );

    let bad_session = MachineOperation::Open {
        name: "gpu-box".into(),
        session: Some("BadSession!".into()),
        preset: None,
        folder: None,
        place_workspace: None,
    };
    assert!(bad_session.validate().is_err());

    let bad_open_folder = MachineOperation::Open {
        name: "gpu-box".into(),
        session: None,
        preset: None,
        folder: Some("relative/folder".into()),
        place_workspace: None,
    };
    assert!(bad_open_folder.validate().is_err());

    let empty_open_folder = MachineOperation::Open {
        name: "gpu-box".into(),
        session: None,
        preset: None,
        folder: Some(String::new()),
        place_workspace: None,
    };
    assert!(empty_open_folder.validate().is_err());
}

#[test]
fn executes_offline_file_operations_and_refuses_open() {
    let temp = tempfile::tempdir().expect("tempdir");
    let machines_path = temp.path().join("machines.json");

    let set_outcome = execute_machines_file_operation(
        &machines_path,
        &MachineOperation::Set(Box::new(crate::machines_file::RegisteredMachinePatch {
            name: "gpu-box".into(),
            host: "127.0.0.1".into(),
            user: Some("root".into()),
            port: Some(2222),
            identity_file: Some("~/.ssh/horizon-machine-gpu-box".into()),
            known_hosts_file: Some("~/.ssh/horizon-machine-gpu-box.known_hosts".into()),
            folder: Some("/workspace".into()),
            provider: Some("RunPod".into()),
            size: Some("NVIDIA A40".into()),
            place: Some("EU-SE-1".into()),
            price_per_hour: Some("$0.59/h".into()),
            task: Some("PR 6: uptime".into()),
            started_at_millis: Some(1_700_000_000_000),
        })),
        false,
    );
    assert!(set_outcome.ok);
    assert!(!set_outcome.live_host_notified);
    assert_eq!(set_outcome.machine.as_ref().map(|m| m.name.as_str()), Some("gpu-box"));
    assert_eq!(
        set_outcome.machine.as_ref().and_then(|m| m.task.as_deref()),
        Some("PR 6: uptime")
    );
    assert_eq!(
        set_outcome.machine.as_ref().and_then(|m| m.started_at_millis),
        Some(1_700_000_000_000)
    );
    assert_eq!(set_outcome.machines.as_ref().map(Vec::len), Some(1));

    // Partial set preserves omitted SSH key/port/facts/task/started_at_millis while updating folder and clearing price_per_hour.
    let partial_op = MachineOperation::Set(Box::new(crate::machines_file::RegisteredMachinePatch {
        name: "GPU-BOX".into(),
        host: "127.0.0.1".into(),
        folder: Some("/workspace/app".into()),
        price_per_hour: Some(String::new()),
        ..crate::machines_file::RegisteredMachinePatch::default()
    }));
    assert!(partial_op.validate().is_ok());
    let partial_outcome = execute_machines_file_operation(&machines_path, &partial_op, false);
    assert!(partial_outcome.ok, "{partial_outcome:?}");
    let merged = partial_outcome.machine.expect("merged machine");
    assert_eq!(merged.user.as_deref(), Some("root"));
    assert_eq!(merged.port, Some(2222));
    assert_eq!(merged.identity_file.as_deref(), Some("~/.ssh/horizon-machine-gpu-box"));
    assert_eq!(
        merged.known_hosts_file.as_deref(),
        Some("~/.ssh/horizon-machine-gpu-box.known_hosts")
    );
    assert_eq!(merged.folder.as_deref(), Some("/workspace/app"));
    assert_eq!(merged.provider.as_deref(), Some("RunPod"));
    assert_eq!(merged.size.as_deref(), Some("NVIDIA A40"));
    assert_eq!(merged.place.as_deref(), Some("EU-SE-1"));
    assert_eq!(merged.price_per_hour, None);
    assert_eq!(merged.task.as_deref(), Some("PR 6: uptime"));
    assert_eq!(merged.started_at_millis, Some(1_700_000_000_000));

    let list_outcome = execute_machines_file_operation(&machines_path, &MachineOperation::List, false);
    assert!(list_outcome.ok);
    assert_eq!(list_outcome.machines.as_ref().map(Vec::len), Some(1));
    assert_eq!(list_outcome.machines.as_deref(), Some(std::slice::from_ref(&merged)));

    let open_outcome = execute_machines_file_operation(
        &machines_path,
        &MachineOperation::Open {
            name: "gpu-box".into(),
            session: None,
            preset: None,
            folder: None,
            place_workspace: None,
        },
        false,
    );
    assert!(!open_outcome.ok);
    assert_eq!(open_outcome.code.as_deref(), Some("host_unavailable"));

    let remove_outcome = execute_machines_file_operation(
        &machines_path,
        &MachineOperation::Remove { name: "gpu-box".into() },
        false,
    );
    assert!(remove_outcome.ok);
    assert_eq!(remove_outcome.machines.as_ref().map(Vec::len), Some(0));
}

#[test]
fn isolates_hosts_claims_once_and_validates_result_and_cancel_identity() {
    let root = tempfile::tempdir().expect("root");
    let host = uuid::Uuid::new_v4().to_string();
    let identity = AgentIdentity::new("horizon:synthetic-agent", Some(&host));

    // Unscoped caller is rejected.
    assert!(
        enqueue_at(
            root.path(),
            AgentIdentity::new("external", None),
            MachineOperation::List,
            Duration::from_secs(5),
        )
        .is_err()
    );

    let request = enqueue_at(root.path(), identity, MachineOperation::List, Duration::from_secs(5)).expect("enqueue");
    assert!(has_pending_at(root.path(), &host).expect("pending"));
    assert!(!has_pending_at(root.path(), "other-host").expect("other host"));
    assert!(claim_at(root.path(), "other-host").expect("other claim").is_empty());

    let claimed = claim_at(root.path(), &host).expect("claim");
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].request_id, request.request_id);
    assert!(claim_at(root.path(), &host).expect("second claim").is_empty());

    complete_at(root.path(), &claimed[0], MachineOutcome::listed(Vec::new(), true)).expect("complete");

    let mut outsider = request.clone();
    outsider.actor = "horizon:other-agent".into();
    assert_eq!(
        take_result_at(root.path(), &outsider).expect_err("wrong actor").kind(),
        io::ErrorKind::PermissionDenied
    );
    let outcome = take_result_at(root.path(), &request)
        .expect("own result")
        .expect("result present");
    assert!(outcome.ok && outcome.live_host_notified);
    assert!(take_result_at(root.path(), &request).expect("consumed").is_none());

    // Cancel removes only the caller's unclaimed request.
    let queued =
        enqueue_at(root.path(), identity, MachineOperation::List, Duration::from_secs(5)).expect("enqueue cancel");
    let mut wrong_caller = queued.clone();
    wrong_caller.actor = "horizon:other-agent".into();
    assert_eq!(
        cancel_at(root.path(), &wrong_caller).expect_err("wrong cancel").kind(),
        io::ErrorKind::PermissionDenied
    );
    cancel_at(root.path(), &queued).expect("cancel");
    cancel_at(root.path(), &queued).expect("idempotent cancel");
    assert!(!path(root.path(), &queued.request_id, "request").exists());
}

#[cfg(unix)]
#[test]
fn enforces_private_permissions_no_symlinks_and_size_bounds() {
    use std::os::unix::fs::PermissionsExt as _;

    let root = tempfile::tempdir().expect("root");
    let host = uuid::Uuid::new_v4().to_string();
    let identity = AgentIdentity::new("horizon:synthetic-agent", Some(&host));

    let request = enqueue_at(root.path(), identity, MachineOperation::List, Duration::from_secs(5)).expect("enqueue");
    let dir = directory(root.path());
    let request_file = path(root.path(), &request.request_id, "request");
    assert_eq!(
        std::fs::metadata(&dir).expect("dir").permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        std::fs::metadata(&request_file).expect("req").permissions().mode() & 0o777,
        0o600
    );

    // Widened directory is refused.
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).expect("widen dir");
    assert!(has_pending_at(root.path(), &host).is_err());
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).expect("restore dir");

    // Symlinked result file is refused.
    let outside = root.path().join("outside.json");
    std::fs::write(&outside, b"{}").expect("outside");
    std::fs::set_permissions(&outside, std::fs::Permissions::from_mode(0o600)).expect("mode");
    let result_file = path(root.path(), &request.request_id, "result");
    std::os::unix::fs::symlink(&outside, &result_file).expect("symlink");
    assert_eq!(
        take_result_at(root.path(), &request)
            .expect_err("symlink result")
            .kind(),
        io::ErrorKind::PermissionDenied
    );
    std::fs::remove_file(&result_file).expect("remove symlink");

    // Oversized result file is rejected.
    let oversized = vec![b' '; usize::try_from(MAX_MACHINE_IPC_BYTES).expect("usize") + 16];
    std::fs::write(&result_file, oversized).expect("write oversized");
    std::fs::set_permissions(&result_file, std::fs::Permissions::from_mode(0o600)).expect("mode");
    assert_eq!(
        take_result_at(root.path(), &request)
            .expect_err("oversized result")
            .kind(),
        io::ErrorKind::InvalidData
    );
}
