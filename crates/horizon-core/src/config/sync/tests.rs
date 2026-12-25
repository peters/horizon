use std::collections::HashSet;
use std::sync::OnceLock;

use horizon_sync_protocol::{
    Attention as SyncAttention, BoardSummary as SyncBoardSummary, DeviceRole, InputOutcome as SyncInputOutcome,
    MAX_ID_BYTES, PanelKind as SyncPanelKind, validate_sync_id,
};

#[cfg(unix)]
use super::identity::resolve_system_hostname;
use super::{
    DEFAULT_DEVICE_MIRROR_ENCODE_BUDGET_PERCENT, DEFAULT_DEVICE_MIRROR_MAX_FPS, DEFAULT_DEVICE_MIRROR_MAX_HEIGHT,
    DeviceMirrorConfig, DeviceMirrorVideoCodec, MAX_SAVED_HOMES, SYNC_PROMPT_LABEL_INPUT, SYNC_PROMPT_LABEL_PERMISSION,
    SYNC_PROMPT_LABEL_QUESTION, SavedHome, SyncConfig, SyncMode, SyncRole, normalize_home_ws_url,
};
use crate::agent_work::BlockedCause;
use crate::attention::Attention;
use crate::board::Board;
use crate::config::{Config, WindowConfig};
use crate::config_store::ConfigStore;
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

    let perm = Config::sync_active_prompt_for_attention(
        PanelKind::Claude,
        "panel-1",
        1_700_000_000,
        3,
        Some(BlockedCause::Permission),
    );
    assert_eq!(perm.prompt_id, "prompt:panel-1:1700000000:3");
    assert!(validate_sync_id(&perm.prompt_id, "prompt_id").is_ok());
    assert_eq!(perm.label, SYNC_PROMPT_LABEL_PERMISSION);

    let long_id = "x".repeat(200);
    let q = Config::sync_active_prompt_for_attention(
        PanelKind::Claude,
        &long_id,
        u64::MAX,
        u64::MAX,
        Some(BlockedCause::Question),
    );
    assert!(validate_sync_id(&q.prompt_id, "prompt_id").is_ok());
    assert_eq!(q.label, SYNC_PROMPT_LABEL_QUESTION);
    assert!(q.approve_bytes.is_empty());
    assert!(q.reject_bytes.is_empty());

    let generic = Config::sync_active_prompt_for_attention(PanelKind::Claude, "panel-2", 99, 0, None);
    assert!(validate_sync_id(&generic.prompt_id, "prompt_id").is_ok());
    assert_eq!(generic.label, SYNC_PROMPT_LABEL_INPUT);
    assert!(generic.approve_bytes.is_empty());
    assert!(generic.reject_bytes.is_empty());
}

#[test]
fn active_prompt_bytes_never_confirm_the_marked_row_on_a_refusal() {
    // Enter takes the marked row, which is "Yes". No agent gets it, and an unmeasured agent gets no buttons.
    for (kind, approve, reject) in [
        (PanelKind::Claude, &b"1"[..], &b"\x1b"[..]),
        (PanelKind::Agy, b"1", b"\x1b"),
        (PanelKind::Codex, b"1", b"\x1b"),
        (PanelKind::OpenCode, b"", b""),
        (PanelKind::KiloCode, b"", b""),
        (PanelKind::Pi, b"", b""),
        (PanelKind::Grok, b"", b""),
    ] {
        let perm = Config::sync_active_prompt_for_attention(kind, "panel-1", 1, 0, Some(BlockedCause::Permission));
        assert_eq!(perm.label, SYNC_PROMPT_LABEL_PERMISSION);
        assert_eq!(
            (&perm.approve_bytes[..], &perm.reject_bytes[..]),
            (approve, reject),
            "{kind:?}"
        );
    }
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

#[test]
fn normalize_home_ws_url_accepts_hosts_ipv6_and_ws_schemes_and_rejects_hostile_inputs() {
    let valid_cases = [
        ("studio-box", "ws://studio-box:8787/sync"),
        (
            "  Studio-Box.Tailnet.TS.Net  ",
            "ws://studio-box.tailnet.ts.net:8787/sync",
        ),
        ("100.64.0.12", "ws://100.64.0.12:8787/sync"),
        ("100.64.0.12:9001", "ws://100.64.0.12:9001/sync"),
        ("[fd7a:115c:a1e0::1]", "ws://[fd7a:115c:a1e0::1]:8787/sync"),
        ("[fd7a:115c:a1e0::1]:9001", "ws://[fd7a:115c:a1e0::1]:9001/sync"),
        ("ws://studio-box", "ws://studio-box:8787/sync"),
        ("ws://studio-box:9001/", "ws://studio-box:9001/sync"),
        ("ws://[fd7a:115c:a1e0::1]/sync/", "ws://[fd7a:115c:a1e0::1]:8787/sync"),
        ("wss://hub.example.com", "wss://hub.example.com:8787/sync"),
        ("WSS://Hub.Example.COM:443/sync", "wss://hub.example.com:443/sync"),
        (
            "wss://hub.example.com:8443/edge/sync",
            "wss://hub.example.com:8443/edge/sync",
        ),
    ];
    for (raw, expected) in valid_cases {
        assert_eq!(normalize_home_ws_url(raw).expect(raw), expected);
    }

    let rejected = [
        "",
        "   ",
        "http://studio-box:8787/sync",
        "https://studio-box:8787/sync",
        "horizon://pair?home=studio-box&code=2345-6789",
        "fd7a:115c:a1e0::1",
        "fd7a:115c:a1e0::1:8787",
        "studio-box:0",
        "ws://studio-box:0/sync",
        "user@studio-box:8787",
        "ws://user:secret@studio-box:8787/sync",
        "ws://studio-box:8787/sync?code=2345-6789",
        "ws://studio-box:8787/sync#frag",
        "ws://studio-box:8787/../etc",
        "ws://studio-box:8787//sync",
        "ws://studio-box:8787\\sync",
        "studio box",
        "studio-box\n",
        "studio-box\t:8787",
        "studio\u{202e}box",
        "-bad-host.example",
    ];
    for bad in rejected {
        assert!(normalize_home_ws_url(bad).is_err(), "expected rejection for {bad:?}");
    }
}

#[test]
fn saved_homes_upsert_dedupe_cap_select_remove_and_fingerprint() {
    let mut cfg = SyncConfig::default();
    assert!(!cfg.is_configured());
    assert!(!cfg.is_advanced_hub_configured());
    assert!(cfg.resolved_hub_url().is_none());
    assert!(cfg.effective_hub_url().is_empty());
    let fp_idle = cfg.fingerprint();

    cfg.mode = SyncMode::Home;
    assert!(cfg.is_configured());
    assert!(cfg.resolved_hub_url().is_none());
    assert!(cfg.effective_hub_url().is_empty());
    assert_eq!(cfg.effective_role(), SyncRole::Full);
    let fp_home = cfg.fingerprint();
    assert_ne!(fp_home, fp_idle);

    let id_alpha = SavedHome::id_for_address("studio-alpha").expect("id alpha");
    let id_beta = SavedHome::id_for_address("[fd7a:115c:a1e0::2]:9000").expect("id beta");
    assert_eq!(
        id_alpha,
        SavedHome::id_for_address("ws://STUDIO-ALPHA:8787/sync").expect("same id")
    );
    assert!(Config::sync_home_token_filename(&id_alpha).is_ok());
    assert!(Config::sync_home_token_filename(&id_beta).is_ok());

    cfg.upsert_home(SavedHome {
        id: id_alpha.clone(),
        name: "  Studio\nAlpha  ".into(),
        address: "studio-alpha".into(),
        role: SyncRole::Full,
        paired_at_ms: 1_000,
        last_used_ms: 1_100,
    })
    .expect("upsert alpha");
    assert_eq!(cfg.homes.len(), 1);
    assert_eq!(cfg.homes[0].name, "Studio Alpha");
    assert_eq!(cfg.homes[0].address, "ws://studio-alpha:8787/sync");
    assert!(cfg.find_home_by_address("STUDIO-ALPHA:8787").is_some());

    // Deduplicate by normalized URL and update active_home_id if ID changes on re-pair.
    assert!(cfg.select_active_home(&id_alpha, 1_200));
    assert_eq!(cfg.mode, SyncMode::Away);
    assert!(cfg.is_configured());
    assert_eq!(cfg.resolved_hub_url().as_deref(), Some("ws://studio-alpha:8787/sync"));
    assert!(cfg.effective_hub_url().is_empty());
    let fp_away_alpha_full = cfg.fingerprint();
    assert_ne!(fp_away_alpha_full, fp_home);

    cfg.upsert_home(SavedHome {
        id: "studio-alpha-node".into(),
        name: "Studio Alpha Renamed".into(),
        address: "ws://studio-alpha:8787/sync/".into(),
        role: SyncRole::ViewAndApprove,
        paired_at_ms: 0,
        last_used_ms: 0,
    })
    .expect("dedupe by url");
    assert_eq!(cfg.homes.len(), 1);
    assert_eq!(cfg.active_home_id.as_deref(), Some("studio-alpha-node"));
    assert_eq!(cfg.active_home().expect("active").paired_at_ms, 1_000);
    assert_eq!(cfg.active_home().expect("active").last_used_ms, 1_200);
    assert_eq!(cfg.effective_role(), SyncRole::ViewAndApprove);
    assert_eq!(cfg.effective_device_role(), DeviceRole::ViewAndApprove);
    let fp_away_alpha_view = cfg.fingerprint();
    assert_ne!(fp_away_alpha_view, fp_away_alpha_full);

    cfg.upsert_home(SavedHome {
        id: id_beta.clone(),
        name: "Lab Beta".into(),
        address: "[fd7a:115c:a1e0::2]:9000".into(),
        role: SyncRole::Full,
        paired_at_ms: 2_000,
        last_used_ms: 2_500,
    })
    .expect("upsert beta");
    cfg.upsert_home(SavedHome {
        id: "cloud-gamma".into(),
        name: "Cloud Gamma".into(),
        address: "100.64.0.33".into(),
        role: SyncRole::Full,
        paired_at_ms: 3_000,
        last_used_ms: 1_800,
    })
    .expect("upsert gamma");
    assert_eq!(cfg.homes.len(), 3);

    assert!(!cfg.select_active_home("missing-home", 9_999));
    assert!(cfg.select_active_home("cloud-gamma", 3_500));
    let fp_away_gamma = cfg.fingerprint();
    assert_ne!(fp_away_gamma, fp_away_alpha_view);
    assert_eq!(cfg.resolved_hub_url().as_deref(), Some("ws://100.64.0.33:8787/sync"));
    assert!(cfg.effective_hub_url().is_empty());

    let removed_gamma = cfg.remove_home("cloud-gamma").expect("remove gamma");
    assert_eq!((removed_gamma.id.as_str(), cfg.mode), ("cloud-gamma", SyncMode::Away));
    assert_eq!(cfg.active_home_id.as_deref(), Some(id_beta.as_str()));
    assert_eq!(
        cfg.resolved_hub_url().as_deref(),
        Some("ws://[fd7a:115c:a1e0::2]:9000/sync")
    );
    assert!(cfg.effective_hub_url().is_empty());

    assert!(cfg.remove_home("studio-alpha-node").is_some());
    assert_eq!(cfg.active_home_id.as_deref(), Some(id_beta.as_str()));
    assert!(cfg.remove_home(&id_beta).is_some());
    assert!(cfg.homes.is_empty() && cfg.active_home_id.is_none());
    assert_eq!(cfg.mode, SyncMode::Off);
    assert!(!cfg.is_configured() && cfg.effective_hub_url().is_empty());
}

#[test]
fn away_mode_keeps_effective_hub_url_empty_even_with_legacy_hub_url_set() {
    let mut cfg = SyncConfig {
        hub_url: "ws://100.64.0.50:8787/sync".into(),
        ..SyncConfig::default()
    };
    cfg.upsert_home(SavedHome {
        id: "studio-home".into(),
        name: "Studio".into(),
        address: "100.64.0.10:8787".into(),
        role: SyncRole::ViewAndApprove,
        paired_at_ms: 1_000,
        last_used_ms: 1_000,
    })
    .expect("upsert");
    assert!(cfg.select_active_home("studio-home", 2_000));
    assert_eq!(cfg.resolved_hub_url().as_deref(), Some("ws://100.64.0.10:8787/sync"));
    assert!(cfg.effective_hub_url().is_empty());
    assert_eq!(cfg.effective_device_role(), DeviceRole::ViewAndApprove);
}

#[test]
fn saved_homes_enforce_max_cap_and_validation_bounds() {
    let mut cfg = SyncConfig::default();
    for idx in 0..MAX_SAVED_HOMES {
        cfg.upsert_home(SavedHome {
            id: format!("home-{idx}"),
            name: format!("Home {idx}"),
            address: format!("100.64.1.{idx}"),
            role: SyncRole::Full,
            paired_at_ms: 100,
            last_used_ms: 100,
        })
        .expect("within MAX_SAVED_HOMES");
    }
    assert!(
        cfg.upsert_home(SavedHome {
            id: "home-overflow".into(),
            name: "Overflow".into(),
            address: "100.64.2.1".into(),
            role: SyncRole::Full,
            paired_at_ms: 100,
            last_used_ms: 100,
        })
        .is_err()
    );
    cfg.upsert_home(SavedHome {
        id: "home-0".into(),
        name: "Home Zero Updated".into(),
        address: "100.64.1.0".into(),
        role: SyncRole::ViewAndApprove,
        paired_at_ms: 100,
        last_used_ms: 200,
    })
    .expect("in-place update at cap");
    cfg.validate().expect("valid at cap");

    cfg.active_home_id = Some("nonexistent-home".into());
    assert!(cfg.validate().is_err());
}

#[cfg(unix)]
#[test]
fn per_home_token_files_enforce_0600_isolate_homes_and_reject_traversal_or_symlinks() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().join(".horizon");
    let tok_legacy = "tok_legacy_0123456789abcdef0123456789ab";
    let tok_node = "tok_node_0123456789abcdef0123456789abcd";
    let tok_local = "tok_local_0123456789abcdef0123456789abc";
    let tok_alpha = "tok_alpha_0123456789abcdef0123456789abc";
    let tok_beta = "tok_beta_0123456789abcdef0123456789abcd";

    Config::write_sync_token(&root, false, tok_legacy).expect("write legacy sub");
    Config::write_sync_token(&root, true, tok_node).expect("write legacy pub");
    Config::write_named_sync_token(&root, "sync-home-local-token", tok_local).expect("write home local");
    Config::write_home_sync_token(&root, "studio.alpha", tok_alpha).expect("write home alpha");
    Config::write_home_sync_token(&root, "lab-beta_2", tok_beta).expect("write home beta");

    let alpha_path = root.join("sync-home-token-studio.alpha");
    let beta_path = root.join("sync-home-token-lab-beta_2");
    assert_eq!(std::fs::metadata(&alpha_path).expect("meta a").mode() & 0o777, 0o600);
    assert_eq!(std::fs::metadata(&beta_path).expect("meta b").mode() & 0o777, 0o600);

    assert_eq!(
        Config::read_home_sync_token(&root, "studio.alpha")
            .expect("read a")
            .as_deref()
            .map(String::as_str),
        Some(tok_alpha)
    );
    assert_eq!(
        Config::read_home_sync_token(&root, "lab-beta_2")
            .expect("read b")
            .as_deref()
            .map(String::as_str),
        Some(tok_beta)
    );

    // Deleting one home token leaves other homes and all legacy/local tokens untouched.
    Config::delete_home_sync_token(&root, "studio.alpha").expect("delete alpha");
    assert!(
        Config::read_home_sync_token(&root, "studio.alpha")
            .expect("gone")
            .is_none()
    );
    assert_eq!(
        Config::read_home_sync_token(&root, "lab-beta_2")
            .expect("beta intact")
            .as_deref()
            .map(String::as_str),
        Some(tok_beta)
    );
    assert_eq!(
        Config::read_sync_token(&root, false)
            .expect("legacy sub intact")
            .as_deref()
            .map(String::as_str),
        Some(tok_legacy)
    );
    assert_eq!(
        Config::read_sync_token(&root, true)
            .expect("legacy pub intact")
            .as_deref()
            .map(String::as_str),
        Some(tok_node)
    );
    assert_eq!(
        Config::read_named_sync_token(&root, "sync-home-local-token", None)
            .expect("home local intact")
            .as_deref()
            .map(String::as_str),
        Some(tok_local)
    );

    // Widened permissions and symlinks are refused on per-home token files.
    std::fs::set_permissions(&beta_path, std::fs::Permissions::from_mode(0o644)).expect("widen");
    assert!(Config::read_home_sync_token(&root, "lab-beta_2").is_err());
    let decoy = tmp.path().join("decoy-token");
    std::fs::write(&decoy, tok_alpha).expect("decoy");
    symlink(&decoy, &alpha_path).expect("symlink");
    assert!(Config::read_home_sync_token(&root, "studio.alpha").is_err());
    assert!(Config::write_home_sync_token(&root, "studio.alpha", tok_alpha).is_err());

    let bad_ids = [
        "",
        ".",
        "..",
        "../secret",
        "..\\secret",
        "foo..bar",
        "sub/home",
        "sub\\home",
        "-leading-dash",
        "colon:id",
        "space id",
        "nul\0id",
    ];
    for bad in bad_ids {
        assert!(
            Config::sync_home_token_filename(bad).is_err(),
            "expected error for {bad:?}"
        );
        assert!(Config::read_home_sync_token(&root, bad).is_err());
        assert!(Config::write_home_sync_token(&root, bad, tok_alpha).is_err());
        assert!(Config::delete_home_sync_token(&root, bad).is_err());
    }
}

#[test]
fn legacy_separate_hub_yaml_upgrade_and_guided_flag_round_trip() {
    let fresh = Config::default();
    assert!(fresh.sync.guided_setup && fresh.sync.effective_guided_setup());
    assert_eq!(fresh.sync.mode, SyncMode::Off);
    assert!(!fresh.sync.is_advanced_hub_configured());
    assert!(!fresh.sync.is_configured());
    assert!(fresh.sync.effective_hub_url().is_empty());

    let mut opt_out_cfg = Config::default();
    opt_out_cfg.sync.guided_setup = false;
    assert_ne!(opt_out_cfg.sync.fingerprint(), fresh.sync.fingerprint());
    let opt_out_yaml = opt_out_cfg.to_yaml().expect("opt-out yaml");
    assert!(opt_out_yaml.contains("guided_setup: false"));
    let opt_out_rt = Config::from_yaml(&opt_out_yaml).expect("parse opt-out yaml");
    assert!(!opt_out_rt.sync.guided_setup && !opt_out_rt.sync.effective_guided_setup());

    let home_alias_yaml = "\
version: 14
sync:
  guided_setup: true
  mode: away
  active_home_id: studio-1
  homes:
    - home_id: studio-1
      display_name: Studio One
      ws_url: ws://100.64.0.70:8787/sync
      role: full
";
    let parsed_alias_home = Config::from_yaml(home_alias_yaml).expect("parse saved home aliases");
    assert!(parsed_alias_home.sync.guided_setup);
    assert_eq!(
        parsed_alias_home.sync.resolved_hub_url().as_deref(),
        Some("ws://100.64.0.70:8787/sync")
    );
    assert!(parsed_alias_home.sync.effective_hub_url().is_empty());
    assert_eq!(parsed_alias_home.sync.active_home().expect("active").name, "Studio One");

    let legacy_yaml = "\
version: 14
sync:
  hub_url: ws://100.64.0.50:8787/sync
  publish_local: true
  subscribe_remote: true
  role: view_and_approve
  display_name: Road Laptop
";
    let from_yaml = Config::from_yaml(legacy_yaml).expect("parse legacy yaml");
    assert_eq!(from_yaml.sync.mode, SyncMode::Off);
    assert!(from_yaml.sync.homes.is_empty());
    assert!(from_yaml.sync.active_home_id.is_none());
    assert!(from_yaml.sync.is_advanced_hub_configured());
    assert!(from_yaml.sync.is_configured());
    assert_eq!(from_yaml.sync.effective_hub_url(), "ws://100.64.0.50:8787/sync");
    assert_eq!(
        from_yaml.sync.resolved_hub_url().as_deref(),
        Some("ws://100.64.0.50:8787/sync")
    );
    assert_eq!(from_yaml.sync.effective_role(), SyncRole::ViewAndApprove);
    assert_eq!(from_yaml.sync.display_name, "Road Laptop");
    assert!(from_yaml.sync.guided_setup);
    let exported_yaml = from_yaml.to_yaml().expect("export yaml");
    assert!(!exported_yaml.contains("guided_setup:"));
    assert!(!exported_yaml.contains("mode:"));
    assert!(!exported_yaml.contains("homes:"));
    assert!(!exported_yaml.contains("active_home_id:"));

    let alias_yaml = "\
version: 14
sync:
  hub_url: ws://100.64.0.51:8787/sync
  publish_local: false
  mirror_remote: true
  role: full
  device_name: Tablet
";
    let from_alias = Config::from_yaml(alias_yaml).expect("parse alias yaml");
    assert_eq!(from_alias.sync.mode, SyncMode::Off);
    assert!(from_alias.sync.is_advanced_hub_configured());
    assert!(from_alias.sync.is_configured());
    assert_eq!(from_alias.sync.effective_hub_url(), "ws://100.64.0.51:8787/sync");
    assert_eq!(from_alias.sync.display_name, "Tablet");
    assert!(!from_alias.sync.publish_local && from_alias.sync.subscribe_remote);

    let mut both_disabled_legacy = from_alias.sync;
    both_disabled_legacy.publish_local = false;
    both_disabled_legacy.subscribe_remote = false;
    assert!(both_disabled_legacy.is_advanced_hub_configured());
    assert!(both_disabled_legacy.is_configured());
    assert_eq!(both_disabled_legacy.effective_hub_url(), "ws://100.64.0.51:8787/sync");
}

#[test]
fn legacy_separate_hub_sqlite_store_upgrade_and_saved_homes_round_trip() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().join(".horizon");
    let legacy_token = "tok_legacy_separate_hub_0123456789abcdef";
    Config::write_sync_token(&root, false, legacy_token).expect("write legacy token");

    let store = ConfigStore::at(root.join("settings.sqlite"));
    store.save(&Config::default(), None).expect("seed store");
    {
        let conn = rusqlite::Connection::open(store.path()).expect("open sqlite");
        conn.execute(
            "UPDATE settings SET data = ?1 WHERE section = 'sync'",
            [r#"{"hub_url":"ws://100.64.0.60:8787/sync","publish_local":true,"mirror_remote":true,"role":"view_and_approve","device_name":"Office Mac"}"#],
        )
        .expect("write legacy sync row");
    }
    let loaded = store.load().expect("load legacy sqlite").expect("present").config;
    assert_eq!(loaded.sync.mode, SyncMode::Off);
    assert!(loaded.sync.homes.is_empty());
    assert!(loaded.sync.active_home_id.is_none());
    assert!(loaded.sync.is_advanced_hub_configured());
    assert!(loaded.sync.is_configured());
    assert_eq!(loaded.sync.effective_hub_url(), "ws://100.64.0.60:8787/sync");
    assert_eq!(loaded.sync.effective_role(), SyncRole::ViewAndApprove);
    assert_eq!(loaded.sync.display_name, "Office Mac");
    assert!(loaded.sync.guided_setup);

    let mut opt_out_cfg = Config::default();
    opt_out_cfg.sync.guided_setup = false;
    store.save(&opt_out_cfg, None).expect("save opt-out store");
    let loaded_opt_out = store.load().expect("load opt-out sqlite").expect("present").config;
    assert!(!loaded_opt_out.sync.guided_setup);

    let mut away_cfg = Config::default();
    away_cfg
        .sync
        .upsert_home(SavedHome {
            id: "studio-home".into(),
            name: "Studio Box".into(),
            address: "100.64.0.10:8787".into(),
            role: SyncRole::ViewAndApprove,
            paired_at_ms: 1_700_000_000_000,
            last_used_ms: 1_700_000_005_000,
        })
        .expect("upsert away home");
    assert!(away_cfg.sync.select_active_home("studio-home", 1_700_000_010_000));
    store.save(&away_cfg, None).expect("save away store");
    let loaded_away = store.load().expect("load away sqlite").expect("present").config;
    assert_eq!(loaded_away.sync, away_cfg.sync);
    assert_eq!(loaded_away.sync.mode, SyncMode::Away);
    assert_eq!(
        loaded_away.sync.resolved_hub_url().as_deref(),
        Some("ws://100.64.0.10:8787/sync")
    );
    assert!(loaded_away.sync.effective_hub_url().is_empty());

    assert_eq!(
        Config::read_sync_token(&root, false)
            .expect("read legacy token")
            .as_deref()
            .map(String::as_str),
        Some(legacy_token)
    );
}

#[test]
fn device_mirror_config_defaults_validate_and_roundtrip_in_settings_store() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = ConfigStore::resolve(&dir.path().join("config.yaml"));

    let defaults = Config::default();
    assert_eq!(defaults.sync.device_mirror.video_codec, DeviceMirrorVideoCodec::Auto);
    assert_eq!(defaults.sync.device_mirror.max_fps, DEFAULT_DEVICE_MIRROR_MAX_FPS);
    assert_eq!(defaults.sync.device_mirror.max_height, DEFAULT_DEVICE_MIRROR_MAX_HEIGHT);
    assert_eq!(
        defaults.sync.device_mirror.encode_budget_percent,
        DEFAULT_DEVICE_MIRROR_ENCODE_BUDGET_PERCENT
    );
    assert!(defaults.sync.validate().is_ok());

    let mut custom = Config::default();
    custom.sync.device_mirror = DeviceMirrorConfig {
        video_codec: DeviceMirrorVideoCodec::Jpeg,
        max_fps: 60,
        max_height: 720,
        encode_budget_percent: 200,
    };
    assert!(custom.sync.validate().is_ok());
    store.save(&custom, None).expect("save custom device_mirror");
    let loaded = store.load().expect("load store").expect("present").config;
    assert_eq!(loaded.sync.device_mirror, custom.sync.device_mirror);

    for bad in [
        DeviceMirrorConfig {
            max_fps: 0,
            ..DeviceMirrorConfig::default()
        },
        DeviceMirrorConfig {
            max_fps: 61,
            ..DeviceMirrorConfig::default()
        },
        DeviceMirrorConfig {
            max_height: 100,
            ..DeviceMirrorConfig::default()
        },
        DeviceMirrorConfig {
            max_height: 2_200,
            ..DeviceMirrorConfig::default()
        },
        DeviceMirrorConfig {
            encode_budget_percent: 24,
            ..DeviceMirrorConfig::default()
        },
        DeviceMirrorConfig {
            encode_budget_percent: 401,
            ..DeviceMirrorConfig::default()
        },
    ] {
        assert!(bad.validate().is_err(), "expected validation failure for {bad:?}");
    }
}
