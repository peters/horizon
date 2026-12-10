use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, AssetRef, document};
use tempfile::TempDir;

use super::make_png;
use crate::conversation_assets::{
    AssetResolveError, ConversationImageWorker, ImageLoadPhase, ImageWorkerPayload, MAX_CONVERSATION_ASSET_BYTES,
    panel_conversation_asset_roots, resolve_asset, resolve_asset_for_open,
};
use crate::panel::conversation::MAX_PANEL_ATTACHED_FILES;
use crate::{Panel, PanelContent, PanelId, PanelKind, Terminal, WorkspaceId};

fn make_agent_panel(cwd: Option<PathBuf>) -> Panel {
    let terminal = Terminal::new_static(24, 80, 200, false, b"", false);
    let mut panel = Panel::from_content(
        PanelId(7),
        WorkspaceId(1),
        PanelKind::Claude,
        PanelContent::Terminal(terminal),
    );
    panel.launch_cwd = cwd;
    panel
}

#[test]
fn panel_conversation_asset_roots_collects_launch_cwd_attached_files_and_agent_sent_files() {
    let temp = TempDir::new().expect("tempdir");
    let work_dir = temp.path().join("project");
    let attached_dir = temp.path().join("attached");
    let sent_dir = temp.path().join("sent");
    let forbidden_dir = temp.path().join("forbidden");
    for dir in [&work_dir, &attached_dir, &sent_dir, &forbidden_dir] {
        fs::create_dir_all(dir).expect("mkdir");
    }

    let cwd_png = work_dir.join("chart.png");
    let attached_png = attached_dir.join("pasted.png");
    let sent_png = sent_dir.join("render.png");
    let person_png = forbidden_dir.join("from-person.png");
    for path in [&cwd_png, &attached_png, &sent_png, &person_png] {
        fs::write(path, make_png(8, 8)).expect("write png");
    }

    let mut panel = make_agent_panel(Some(work_dir.clone()));
    panel.record_attached_file(attached_png.clone());

    let lines = TerminalLines::from_raw_lines(
        0,
        [
            format!("\u{276f} Check \u{203a} [image] {} (1.0 KB)", person_png.display()),
            String::new(),
            format!(
                "\u{23fa} Rendered chart: \u{203a} [image] {} (1.2 KB)",
                sent_png.display()
            ),
            "  ![local](chart.png)".to_owned(),
        ],
    );
    let doc = document::build(AgentKind::Claude, &lines, None);
    assert!(doc.has_embeds());
    assert_eq!(
        doc.agent_sent_files,
        vec![AssetRef::new(sent_png.display().to_string())]
    );

    let roots = panel_conversation_asset_roots(&panel, &doc);
    assert_eq!(roots.panel_cwd, Some(work_dir));
    assert_eq!(roots.attached_files, vec![attached_png.clone()]);
    assert_eq!(
        roots.agent_sent_files,
        vec![AssetRef::new(sent_png.display().to_string())]
    );
    assert_eq!(roots.max_bytes, MAX_CONVERSATION_ASSET_BYTES);

    assert!(resolve_asset(&AssetRef::new("chart.png"), &roots).is_ok());
    assert!(resolve_asset(&AssetRef::new(attached_png.display().to_string()), &roots).is_ok());
    assert!(resolve_asset(&AssetRef::new(sent_png.display().to_string()), &roots).is_ok());
    assert_eq!(
        resolve_asset(&AssetRef::new(person_png.display().to_string()), &roots),
        Err(AssetResolveError::OutsideAllowedRoots)
    );
}

#[test]
fn panel_attached_files_are_bounded_and_deduplicated() {
    let mut panel = make_agent_panel(None);
    assert_eq!(panel.attached_files_version(), 0);

    for i in 0..(MAX_PANEL_ATTACHED_FILES + 20) {
        panel.record_attached_file(PathBuf::from(format!("/tmp/attach-{i}.png")));
    }
    assert_eq!(panel.attached_files().len(), MAX_PANEL_ATTACHED_FILES);
    assert_eq!(
        panel.attached_files().first(),
        Some(&PathBuf::from("/tmp/attach-20.png"))
    );
    let version_before = panel.attached_files_version();
    // Re-recording the most recent path is a no-op.
    panel.record_attached_file(PathBuf::from(format!(
        "/tmp/attach-{}.png",
        MAX_PANEL_ATTACHED_FILES + 19
    )));
    assert_eq!(panel.attached_files_version(), version_before);
}

#[test]
fn resolve_asset_for_open_allows_oversized_file_inside_roots_and_refuses_outside() {
    let temp = TempDir::new().expect("tempdir");
    let allowed = temp.path().join("allowed");
    let outside = temp.path().join("outside");
    fs::create_dir_all(&allowed).expect("mkdir");
    fs::create_dir_all(&outside).expect("mkdir");

    let big = allowed.join("big.bin");
    fs::write(&big, vec![0u8; 4096]).expect("write big");
    let secret = outside.join("secret.png");
    fs::write(&secret, make_png(4, 4)).expect("write secret");

    let mut roots = crate::conversation_assets::ConversationAssetRoots::for_panel(Some(allowed));
    roots.max_bytes = 64;

    assert!(matches!(
        resolve_asset(&AssetRef::new("big.bin"), &roots),
        Err(AssetResolveError::TooLarge { .. })
    ));
    assert!(resolve_asset_for_open(&AssetRef::new("big.bin"), &roots).is_ok());
    assert_eq!(
        resolve_asset_for_open(&AssetRef::new(secret.display().to_string()), &roots),
        Err(AssetResolveError::OutsideAllowedRoots)
    );
    assert_eq!(
        resolve_asset_for_open(&AssetRef::new("https://example.com/a.png"), &roots),
        Err(AssetResolveError::NetworkOrUrlRefused)
    );
}

#[test]
fn lazy_shared_worker_starts_only_on_first_job_routes_per_client_and_gates_open_asset() {
    let temp = TempDir::new().expect("tempdir");
    let dir_a = temp.path().join("a");
    let dir_b = temp.path().join("b");
    let outside = temp.path().join("outside");
    for d in [&dir_a, &dir_b, &outside] {
        fs::create_dir_all(d).expect("mkdir");
    }
    fs::write(dir_a.join("one.png"), make_png(12, 8)).expect("write one");
    fs::write(dir_b.join("two.png"), make_png(6, 10)).expect("write two");
    let outside_file = outside.join("nope.png");
    fs::write(&outside_file, make_png(4, 4)).expect("write nope");

    let worker = ConversationImageWorker::new();
    assert!(!worker.is_running(), "lazy worker must not start a thread on new()");

    let client_a = worker.client(None);
    let client_b = worker.client(None);
    assert!(
        !worker.is_running(),
        "creating clients must not start the worker thread"
    );

    let roots_a = crate::conversation_assets::ConversationAssetRoots::for_panel(Some(dir_a));
    let roots_b = crate::conversation_assets::ConversationAssetRoots::for_panel(Some(dir_b));

    assert!(
        client_a
            .submit(
                1,
                AssetRef::new("one.png"),
                roots_a.clone(),
                ImageLoadPhase::ProbeHeader
            )
            .is_some()
    );
    assert!(
        client_b
            .submit(1, AssetRef::new("two.png"), roots_b, ImageLoadPhase::ProbeHeader)
            .is_some()
    );

    let deadline = Instant::now() + Duration::from_secs(3);
    let mut got_a = None;
    let mut got_b = None;
    while (got_a.is_none() || got_b.is_none()) && Instant::now() < deadline {
        if got_a.is_none() {
            got_a = client_a.try_recv();
        }
        if got_b.is_none() {
            got_b = client_b.try_recv();
        }
        std::thread::sleep(Duration::from_millis(5));
    }

    let out_a = got_a.expect("client A outcome");
    let out_b = got_b.expect("client B outcome");
    assert_eq!(out_a.asset, AssetRef::new("one.png"));
    assert!(matches!(
        out_a.result,
        Ok(ImageWorkerPayload::Header { file_size: [12, 8], .. })
    ));
    assert_eq!(out_b.asset, AssetRef::new("two.png"));
    assert!(matches!(
        out_b.result,
        Ok(ImageWorkerPayload::Header { file_size: [6, 10], .. })
    ));

    // open_asset refuses outside path and opens allowed path.
    let open_count = Arc::new(AtomicUsize::new(0));
    let open_count_ref = Arc::clone(&open_count);
    let opener: Arc<dyn Fn(&std::path::Path) + Send + Sync> = Arc::new(move |_path: &std::path::Path| {
        open_count_ref.fetch_add(1, Ordering::SeqCst);
    });
    assert!(worker.open_asset(
        AssetRef::new(outside_file.display().to_string()),
        roots_a.clone(),
        Arc::clone(&opener),
    ));
    assert!(worker.open_asset(AssetRef::new("one.png"), roots_a, opener));

    let open_deadline = Instant::now() + Duration::from_secs(3);
    while open_count.load(Ordering::SeqCst) < 1 && Instant::now() < open_deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(open_count.load(Ordering::SeqCst), 1, "only the allowed path may open");
    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

#[cfg(unix)]
#[test]
fn own_upload_symlinked_folder_and_toctou_swap_are_refused() {
    use std::os::unix::fs::PermissionsExt as _;

    use crate::conversation_assets::resolve::open_resolved_asset_with_hook;
    use crate::conversation_assets::{ConversationAssetRoots, PanelUploadScope};
    use crate::sync::panel_upload::{node_folder, panel_folder, upload_root};

    let temp = TempDir::new().expect("tempdir");
    let home = temp.path().join("home");
    let outside = temp.path().join("outside");
    fs::create_dir_all(&home).expect("mkdir home");
    fs::create_dir_all(&outside).expect("mkdir outside");
    let secret = outside.join("secret.png");
    fs::write(&secret, make_png(8, 8)).expect("write secret");

    let root = upload_root(&home, None);
    let node_dir = node_folder("node-1").expect("node folder");
    let panel_dir = panel_folder("node-1", "p1").expect("panel folder");
    fs::create_dir_all(root.parent().expect("horizon dir")).expect("mkdir horizon");
    for private_dir in [&root, &root.join(&node_dir)] {
        fs::create_dir_all(private_dir).expect("mkdir private");
        fs::set_permissions(private_dir, fs::Permissions::from_mode(0o700)).expect("chmod 0700");
    }

    let own_panel_path = root.join(&node_dir).join(&panel_dir);
    let scope = PanelUploadScope::new(Some(root), Some(home.clone()), "node-1", "p1").expect("scope");
    let mut roots = ConversationAssetRoots::for_panel(None);
    roots.panel_upload = Some(scope);

    // Replacing the panel upload folder itself with a symlink must be refused.
    std::os::unix::fs::symlink(&outside, &own_panel_path).expect("symlink panel dir");
    let fake_in_symlink_dir = own_panel_path.join("11111111-1111-4111-8111-111111111111.png");
    assert_eq!(
        resolve_asset(&AssetRef::new(fake_in_symlink_dir.display().to_string()), &roots),
        Err(AssetResolveError::OutsideAllowedRoots)
    );
    fs::remove_file(&own_panel_path).expect("remove symlink panel dir");

    // Create a real private panel upload folder and test TOCTOU swap between statat and openat.
    fs::create_dir_all(&own_panel_path).expect("mkdir own panel");
    fs::set_permissions(&own_panel_path, fs::Permissions::from_mode(0o700)).expect("chmod own 0700");
    let target = own_panel_path.join("22222222-2222-4222-8222-222222222222.png");
    fs::write(&target, make_png(12, 12)).expect("write target");

    let swap_target = target.clone();
    let swap_secret = secret.clone();
    let swapped_to_symlink = open_resolved_asset_with_hook(
        &AssetRef::new(target.display().to_string()),
        &roots,
        Some(&home),
        &move || {
            let _ = fs::remove_file(&swap_target);
            let _ = std::os::unix::fs::symlink(&swap_secret, &swap_target);
        },
    );
    assert_eq!(swapped_to_symlink.err(), Some(AssetResolveError::OutsideAllowedRoots));
}
