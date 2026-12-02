use std::collections::HashSet;
use std::sync::OnceLock;

use horizon_sync_protocol::{
    Attention as SyncAttention, BoardSummary as SyncBoardSummary, DeviceRole, InputOutcome as SyncInputOutcome,
    MAX_ID_BYTES, PanelKind as SyncPanelKind, validate_sync_id,
};

#[cfg(unix)]
use super::identity::resolve_system_hostname;
use super::{SYNC_PROMPT_LABEL_INPUT, SYNC_PROMPT_LABEL_PERMISSION, SYNC_PROMPT_LABEL_QUESTION, SyncConfig};
use crate::agent_work::BlockedCause;
use crate::attention::Attention;
use crate::board::Board;
use crate::config::{Config, WindowConfig};
use crate::panel::{Panel, PanelContent, PanelId, PanelKind};
use crate::runtime_state::{DetachedWorkspaceState, RuntimeState};
use crate::sync::SyncInputRecord;
use crate::terminal::Terminal;
use crate::view::CanvasViewState;

#[test]
fn sync_config_and_view_helpers_round_trip_deterministically() {
    let def = Config::default();
    assert!(def.sync.enabled && def.sync.publish_local && def.sync.subscribe_remote && def.sync.hub_url.is_empty());
    assert!(!def.to_yaml().expect("yaml").contains("\nsync:"));
    let off = Config::from_yaml("version: 14\nsync:\n  enabled: false\n").expect("off");
    assert!(!off.sync.enabled && Config::from_yaml(&off.to_yaml().expect("y")).expect("rt").sync == off.sync);
    let yaml = "version: 14\nsync:\n  hub_url: ws://127.0.0.1:8787/sync\n  node_id: studio-box\n  role: view_and_approve\n  publish_local: false\n";
    let parsed = Config::from_yaml(yaml).expect("parse");
    let rt = Config::from_yaml(&parsed.to_yaml().expect("yaml")).expect("rt");
    assert!(parsed.sync.enabled && parsed.sync.device_role() == DeviceRole::ViewAndApprove && rt.sync == parsed.sync);
    assert!(Config::from_yaml("version: 14\nsync:\n  hub_url: https://bad.example/sync\n").is_err());
    assert!(Config::from_yaml("version: 14\nsync:\n  node_id: 'bad space'\n").is_err());

    let [k_b, k_a, k_c] = [("b", "2"), ("a", "1"), ("c", "3")].map(|(n, p)| (n.into(), p.into()));
    let vis = Config::compute_visible_sync_panels(&[(k_b, true, false), (k_a, false, true), (k_c, false, false)]);
    assert!(vis.len() == 2 && vis[0].node_id == "a" && vis[1].node_id == "b");
    assert_eq!(Config::sync_origin_chip_label("studio", true), "On studio");
    assert_eq!(Config::sync_origin_chip_label("studio", false), "On studio · Offline");
    assert!(Config::should_request_scrollback_page((0, 40), (1, 20), None).is_none());
    assert_eq!(
        Config::should_request_scrollback_page((30, 40), (1, 20), None),
        Some((1, 20))
    );
    assert!(Config::should_request_scrollback_page((30, 40), (1, 20), Some((1, 20))).is_none());

    let (mut prev, mut seen) = (None, HashSet::new());
    assert!(Config::collect_input_failure_notice(Some("full"), &mut prev, &[], &mut seen).is_some());
    assert!(Config::collect_input_failure_notice(Some("full"), &mut prev, &[], &mut seen).is_none());
    let mut rec = SyncInputRecord::default();
    (rec.input_seq, rec.target_node_id, rec.outcome) = (4, "s".into(), Some(SyncInputOutcome::RoleDenied));
    let msg = Config::collect_input_failure_notice(None, &mut prev, std::slice::from_ref(&rec), &mut seen);
    assert!(msg.is_some_and(|m| m.contains("view & approve")));
    assert!(Config::collect_input_failure_notice(None, &mut prev, &[rec], &mut seen).is_none());

    let mut sum = SyncBoardSummary::default();
    let mut n = horizon_sync_protocol::NodeSummary::default();
    let mut p = horizon_sync_protocol::PanelSummary::default();
    (n.node_id, n.display_name, n.online) = ("s".into(), "Studio".into(), true);
    (p.node_id, p.panel_id) = ("s".into(), "p1".into());
    sum.nodes.push(n);
    sum.panels.push(p);
    let rows = Config::sync_node_rows(Some(&sum), "local");
    assert!(rows.len() == 1 && rows[0].1 && !rows[0].3 && rows[0].2 == 1);

    assert_eq!(
        Config::from_sync_attention(SyncAttention::Idle as i32),
        (Attention::Idle, false)
    );
    assert_eq!(
        Config::from_sync_attention(SyncAttention::Working as i32),
        (Attention::Working, false)
    );
    assert_eq!(
        Config::from_sync_attention(SyncAttention::Background as i32),
        (Attention::Background, false)
    );
    assert_eq!(
        Config::from_sync_attention(SyncAttention::Done as i32),
        (Attention::Done, false)
    );
    assert_eq!(
        Config::from_sync_attention(SyncAttention::NeedsYou as i32),
        (Attention::NeedsYou, false)
    );
    assert_eq!(
        Config::from_sync_attention(SyncAttention::Exited as i32),
        (Attention::Idle, true)
    );

    let perm = Config::sync_active_prompt_for_attention("panel-1", 1_700_000_000, Some(BlockedCause::Permission));
    assert_eq!(perm.prompt_id, "prompt:panel-1:1700000000");
    assert!(validate_sync_id(&perm.prompt_id, "prompt_id").is_ok());
    assert_eq!(perm.label, SYNC_PROMPT_LABEL_PERMISSION);
    assert_eq!(perm.approve_bytes, b"y\r");
    assert_eq!(perm.reject_bytes, b"n\r");

    let long_id = "x".repeat(200);
    let q = Config::sync_active_prompt_for_attention(&long_id, 42, Some(BlockedCause::Question));
    assert!(validate_sync_id(&q.prompt_id, "prompt_id").is_ok());
    assert_eq!(q.label, SYNC_PROMPT_LABEL_QUESTION);
    assert!(q.approve_bytes.is_empty());
    assert!(q.reject_bytes.is_empty());

    let generic = Config::sync_active_prompt_for_attention("panel-2", 99, None);
    assert!(validate_sync_id(&generic.prompt_id, "prompt_id").is_ok());
    assert_eq!(generic.label, SYNC_PROMPT_LABEL_INPUT);
    assert!(generic.approve_bytes.is_empty());
    assert!(generic.reject_bytes.is_empty());
}

#[test]
fn runtime_state_excludes_transient_only_mirror_workspaces_and_keeps_user_workspaces() {
    let mut b = Board::new();
    let (empty_ws, empty_remote_ws, mirror_ws, mixed_ws) = (
        b.create_workspace("empty"),
        b.create_workspace("empty-remote"),
        b.create_workspace("mirror"),
        b.create_workspace("work"),
    );
    b.workspace_mut(empty_remote_ws).expect("empty remote").transient = true;
    let workspace_local_id = b.workspace(mirror_ws).expect("ws").local_id.clone();
    for (id, ws, transient) in [(101, mirror_ws, true), (102, mixed_ws, false), (103, mixed_ws, true)] {
        let (term, _) = Terminal::spawn_synced_mirror(24, 80, 1_000);
        let mut p = Panel::from_content(PanelId(id), ws, PanelKind::Shell, PanelContent::Terminal(term));
        p.transient = transient;
        b.panels.push(p);
        b.workspace_mut(ws).expect("ws").add_panel(PanelId(id));
    }
    (b.active_workspace, b.focused) = (Some(mirror_ws), Some(PanelId(101)));
    let det = vec![DetachedWorkspaceState {
        workspace_local_id,
        window: WindowConfig::default(),
    }];
    let (win, view) = (WindowConfig::default(), CanvasViewState::default());
    let st = RuntimeState::from_board_with_detached_workspaces(&b, win, view, det);
    let names: Vec<_> = st
        .workspaces
        .iter()
        .map(|w| (w.name.as_str(), w.panels.len()))
        .collect();
    assert!(empty_ws.0 > 0 && names == [("empty", 0), ("work", 1)]);
    let clean_refs = st.active_workspace_local_id.is_none() && st.focused_panel_local_id.is_none();
    assert!(clean_refs && st.detached_workspaces.is_empty());

    assert_eq!(
        Config::from_sync_panel_kind(SyncPanelKind::Device as i32),
        PanelKind::Device
    );
    assert!(Config::sync_panel_supports_terminal_mirror(SyncPanelKind::Shell as i32));
    assert!(Config::sync_panel_supports_terminal_mirror(
        SyncPanelKind::Command as i32
    ));
    assert!(!Config::sync_panel_supports_terminal_mirror(
        SyncPanelKind::Browser as i32
    ));
    assert!(!Config::sync_panel_supports_terminal_mirror(
        SyncPanelKind::Device as i32
    ));
    assert!(!Config::sync_panel_supports_terminal_mirror(
        SyncPanelKind::Unspecified as i32
    ));
    assert!(!Config::sync_panel_supports_terminal_mirror(999));
    assert_eq!(
        Config::sync_placeholder_kind_label(SyncPanelKind::Device as i32),
        "Device"
    );
    assert_eq!(Config::sync_placeholder_kind_label(999), "Unknown");
}

#[cfg(unix)]
#[test]
fn private_token_store_enforces_0600_and_rejects_widened_modes_or_symlinks() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().join(".horizon");
    let secret = "tok_0123456789abcdef0123456789abcdef";
    Config::write_sync_token(&root, false, secret).expect("write");
    let path = root.join("sync-bearer-token");
    assert_eq!(std::fs::metadata(&path).expect("meta").mode() & 0o777, 0o600);
    let loaded = Config::read_sync_token(&root, false).expect("read");
    assert_eq!(loaded.as_deref().map(String::as_str), Some(secret));
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("widen");
    assert!(Config::read_sync_token(&root, false).is_err());
    Config::delete_sync_token(&root, false).expect("delete");
    let decoy = tmp.path().join("decoy");
    std::fs::write(&decoy, secret).expect("decoy");
    symlink(&decoy, &path).expect("symlink");
    assert!(Config::read_sync_token(&root, false).is_err());
    assert!(Config::write_sync_token(&root, false, secret).is_err());
}

#[test]
fn default_identity_uses_hostname_and_unique_machine_suffix() {
    let cfg = SyncConfig::default();
    let (n1, d1, l1) = cfg.effective_identity_with(Some("Studio-Box.Local"), Some(b"machine-id-alpha\n"));
    let (n2, d2, l2) = cfg.effective_identity_with(Some("Studio-Box.Local"), Some(b"machine-id-beta\n"));
    let (_, d1_same, _) = cfg.effective_identity_with(Some("Studio-Box.Local"), Some(b"machine-id-alpha"));
    assert_eq!(n1, "studio-box.local");
    assert_eq!(n2, "studio-box.local");
    assert_eq!(l1, "studio-box.local");
    assert_eq!(l2, "studio-box.local");
    assert_eq!(d1, d1_same);
    assert_ne!(d1, d2);
    assert!(d1.starts_with("dev-studio-box.local-"));
    assert!(validate_sync_id(&d1, "device_id").is_ok());
    assert!(validate_sync_id(&d2, "device_id").is_ok());

    let (fallback_node_a, fallback_dev_a, _) = cfg.effective_identity_with(None, Some(b"host-1"));
    let (fallback_node_b, fallback_dev_b, _) = cfg.effective_identity_with(None, Some(b"host-2"));
    assert_eq!(
        (fallback_node_a.as_str(), fallback_node_b.as_str()),
        ("workstation", "workstation")
    );
    assert_ne!(fallback_dev_a, fallback_dev_b);

    let long_host = "a".repeat(MAX_ID_BYTES + 20);
    let (_, long_d1, _) = cfg.effective_identity_with(Some(&long_host), Some(b"host-1"));
    let (_, long_d2, _) = cfg.effective_identity_with(Some(&long_host), Some(b"host-2"));
    assert!(long_d1.len() <= MAX_ID_BYTES && long_d2.len() <= MAX_ID_BYTES);
    assert_ne!(long_d1, long_d2);
    assert!(validate_sync_id(&long_d1, "device_id").is_ok());

    let explicit = SyncConfig {
        node_id: "custom-node".into(),
        device_id: "custom-dev".into(),
        ..SyncConfig::default()
    };
    let (en, ed, _) = explicit.effective_identity_with(Some("other-host"), Some(b"machine-id-alpha"));
    assert_eq!((en.as_str(), ed.as_str()), ("custom-node", "custom-dev"));

    #[cfg(unix)]
    assert!(resolve_system_hostname().is_some());
}

#[test]
fn effective_identity_avoids_disk_reads_until_machine_id_cache_is_warmed() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let cfg = SyncConfig::default();
    let cache: OnceLock<Option<Vec<u8>>> = OnceLock::new();
    let reads = AtomicUsize::new(0);

    let (n0, d0, _) = cfg.effective_identity_from_cache(Some("my-host"), &cache);
    assert_eq!((n0.as_str(), d0.as_str()), ("my-host", "dev-my-host"));
    assert!(cache.get().is_none());
    assert_eq!(reads.load(Ordering::SeqCst), 0);

    let _ = cache.get_or_init(|| {
        reads.fetch_add(1, Ordering::SeqCst);
        Some(b"machine-xyz\n".to_vec())
    });
    let (n1, d1, _) = cfg.effective_identity_from_cache(Some("my-host"), &cache);
    let (_, expected_d, _) = cfg.effective_identity_with(Some("my-host"), Some(b"machine-xyz"));
    assert_eq!((n1.as_str(), d1.as_str()), ("my-host", expected_d.as_str()));
    assert_eq!(reads.load(Ordering::SeqCst), 1);

    SyncConfig::warm_machine_id_cache();
    let (live_n, live_d, _) = cfg.effective_identity();
    assert!(validate_sync_id(&live_n, "node_id").is_ok());
    assert!(validate_sync_id(&live_d, "device_id").is_ok());
}
