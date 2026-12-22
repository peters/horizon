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

#[cfg(unix)]
fn create_private_upload_dir(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt as _;

    fs::create_dir_all(path).expect("mkdir private upload dir");
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).expect("chmod 0700");
}

#[cfg(unix)]
struct PanelAUploadDirs {
    root: PathBuf,
    node_dir: String,
    panel_a_dir: String,
    panel_a_path: PathBuf,
    old_panel_a_path: PathBuf,
}

#[cfg(unix)]
fn setup_panel_a_uploads(home: &std::path::Path) -> PanelAUploadDirs {
    use crate::sync::panel_upload::{OLD_UPLOADS, node_folder, panel_folder, upload_root};

    let root = upload_root(home, None);
    let node_dir = node_folder("node-1").expect("node folder");
    let panel_a_dir = panel_folder("node-1", "panel-a").expect("panel a folder");
    let panel_a_path = root.join(&node_dir).join(&panel_a_dir);
    fs::create_dir_all(root.parent().expect("horizon dir")).expect("mkdir horizon");
    for private_dir in [&root, &root.join(&node_dir), &panel_a_path] {
        create_private_upload_dir(private_dir);
    }
    let old_root = home.join(OLD_UPLOADS);
    let old_panel_a_path = old_root.join(&panel_a_dir);
    for private_dir in [&old_root, &old_panel_a_path] {
        create_private_upload_dir(private_dir);
    }
    PanelAUploadDirs {
        root,
        node_dir,
        panel_a_dir,
        panel_a_path,
        old_panel_a_path,
    }
}

#[cfg(target_os = "macos")]
#[test]
fn macos_case_changed_upload_path_for_another_panel_is_refused() {
    use std::os::unix::fs::MetadataExt as _;

    use crate::conversation_assets::resolve::resolve_asset_with_home;
    use crate::conversation_assets::{ConversationAssetRoots, PanelUploadScope};

    let temp = TempDir::new().expect("tempdir");
    let home = temp.path().join("home");
    fs::create_dir_all(&home).expect("mkdir home");
    let dirs = setup_panel_a_uploads(&home);

    // Confirm case-insensitive APFS on this volume.
    let orig_meta = fs::metadata(&dirs.root).expect("stat orig root");
    let alt_meta = fs::metadata(home.join("library/caches/Horizon/panel-files")).expect("stat alt-case root");
    assert_eq!(
        (orig_meta.dev(), orig_meta.ino()),
        (alt_meta.dev(), alt_meta.ino()),
        "test volume must be case-insensitive APFS"
    );

    let cur_file = "11111111-1111-4111-8111-111111111111.png";
    let old_file = "22222222-2222-4222-8222-222222222222.png";
    let foreign_file = "readme.png";
    fs::write(dirs.panel_a_path.join(cur_file), make_png(16, 16)).expect("write cur upload");
    fs::write(dirs.old_panel_a_path.join(old_file), make_png(16, 16)).expect("write old upload");
    fs::write(dirs.panel_a_path.join(foreign_file), make_png(16, 16)).expect("write foreign file");

    let scope_b =
        PanelUploadScope::new(Some(dirs.root.clone()), Some(home.clone()), "node-1", "panel-b").expect("scope b");
    let mut roots_b = ConversationAssetRoots::for_panel(Some(home.clone()));
    roots_b.panel_upload = Some(scope_b);

    let node_dir = &dirs.node_dir;
    let panel_a_dir = &dirs.panel_a_dir;
    let cur_tilde = format!("~/library/caches/Horizon/panel-files/{node_dir}/{panel_a_dir}/{cur_file}");
    let cur_abs = format!(
        "{}/library/caches/Horizon/panel-files/{node_dir}/{panel_a_dir}/{cur_file}",
        home.display()
    );
    let cur_rel = format!("library/caches/Horizon/panel-files/{node_dir}/{panel_a_dir}/{cur_file}");
    let old_tilde = format!("~/.HORIZON-panel-files/{panel_a_dir}/{old_file}");
    let old_abs = format!("{}/.HORIZON-panel-files/{panel_a_dir}/{old_file}", home.display());
    let old_rel = format!(".HORIZON-panel-files/{panel_a_dir}/{old_file}");

    let mut served_before_refusal = Vec::new();
    for (label, raw) in [
        ("current_tilde", &cur_tilde),
        ("current_abs", &cur_abs),
        ("current_rel", &cur_rel),
        ("legacy_tilde", &old_tilde),
        ("legacy_abs", &old_abs),
        ("legacy_rel", &old_rel),
    ] {
        let outcome = resolve_asset_with_home(&AssetRef::new(raw), &roots_b, Some(&home));
        if outcome != Err(AssetResolveError::OutsideAllowedRoots) {
            served_before_refusal.push(format!("{label}: {outcome:?}"));
        }
    }
    assert!(
        served_before_refusal.is_empty(),
        "changed-case upload paths must be refused for panel B, got:\n{}",
        served_before_refusal.join("\n")
    );

    // Even if panel B's agent emits a changed-case sent-file marker, directory identity refuses it.
    let mut roots_b_sent = roots_b;
    roots_b_sent.panel_cwd = None;
    roots_b_sent.agent_sent_files = vec![AssetRef::new(&cur_tilde), AssetRef::new(&old_tilde)];
    for raw in [&cur_tilde, &old_tilde] {
        assert_eq!(
            resolve_asset_with_home(&AssetRef::new(raw), &roots_b_sent, Some(&home)),
            Err(AssetResolveError::OutsideAllowedRoots)
        );
    }

    // Panel A's own complete uploads resolve by opened parent directory identity, while a foreign name stays refused.
    let scope_a = PanelUploadScope::new(Some(dirs.root), Some(home.clone()), "node-1", "panel-a").expect("scope a");
    let mut roots_a = ConversationAssetRoots::for_panel(Some(home.clone()));
    roots_a.panel_upload = Some(scope_a);
    assert!(resolve_asset_with_home(&AssetRef::new(&cur_tilde), &roots_a, Some(&home)).is_ok());
    assert!(resolve_asset_with_home(&AssetRef::new(&old_tilde), &roots_a, Some(&home)).is_ok());
    let foreign_tilde = format!("~/library/caches/Horizon/panel-files/{node_dir}/{panel_a_dir}/{foreign_file}");
    assert_eq!(
        resolve_asset_with_home(&AssetRef::new(&foreign_tilde), &roots_a, Some(&home)),
        Err(AssetResolveError::OutsideAllowedRoots)
    );
}

#[cfg(target_os = "macos")]
#[test]
fn macos_nfd_nfc_upload_path_for_another_panel_is_refused() {
    use std::os::unix::fs::MetadataExt as _;

    use crate::conversation_assets::resolve::resolve_asset_with_home;
    use crate::conversation_assets::{ConversationAssetRoots, PanelUploadScope};

    let temp = TempDir::new().expect("tempdir");
    let composed_home = temp.path().join("caf\u{00e9}");
    let decomposed_home = temp.path().join("cafe\u{0301}");
    fs::create_dir_all(&composed_home).expect("mkdir nfc home");

    let composed_meta = fs::metadata(&composed_home).expect("stat nfc");
    let decomposed_meta = fs::metadata(&decomposed_home).expect("stat nfd");
    assert_eq!(
        (composed_meta.dev(), composed_meta.ino()),
        (decomposed_meta.dev(), decomposed_meta.ino()),
        "test volume must fold NFC and NFD folder names"
    );

    let dirs = setup_panel_a_uploads(&composed_home);
    let cur_file = "33333333-3333-4333-8333-333333333333.png";
    let old_file = "44444444-4444-4444-8444-444444444444.png";
    fs::write(dirs.panel_a_path.join(cur_file), make_png(16, 16)).expect("write cur upload");
    fs::write(dirs.old_panel_a_path.join(old_file), make_png(16, 16)).expect("write old upload");

    let scope_b = PanelUploadScope::new(
        Some(dirs.root.clone()),
        Some(composed_home.clone()),
        "node-1",
        "panel-b",
    )
    .expect("scope b");
    let mut roots_b = ConversationAssetRoots::for_panel(Some(temp.path().to_path_buf()));
    roots_b.panel_upload = Some(scope_b);

    let nfd_cur = format!(
        "{}/Library/Caches/horizon/panel-files/{}/{}/{cur_file}",
        decomposed_home.display(),
        dirs.node_dir,
        dirs.panel_a_dir
    );
    let nfd_old = format!(
        "{}/.horizon-panel-files/{}/{old_file}",
        decomposed_home.display(),
        dirs.panel_a_dir
    );

    let mut nfd_failures = Vec::new();
    for (label, raw) in [("nfd_current", &nfd_cur), ("nfd_legacy", &nfd_old)] {
        let outcome = resolve_asset_with_home(&AssetRef::new(raw), &roots_b, Some(&composed_home));
        if outcome != Err(AssetResolveError::OutsideAllowedRoots) {
            nfd_failures.push(format!("{label}: {outcome:?}"));
        }
    }
    assert!(
        nfd_failures.is_empty(),
        "NFD upload paths must be refused for panel B, got:\n{}",
        nfd_failures.join("\n")
    );

    let mut roots_b_sent = roots_b;
    roots_b_sent.panel_cwd = None;
    roots_b_sent.agent_sent_files = vec![AssetRef::new(&nfd_cur), AssetRef::new(&nfd_old)];
    for raw in [&nfd_cur, &nfd_old] {
        assert_eq!(
            resolve_asset_with_home(&AssetRef::new(raw), &roots_b_sent, Some(&composed_home)),
            Err(AssetResolveError::OutsideAllowedRoots)
        );
    }

    let scope_a =
        PanelUploadScope::new(Some(dirs.root), Some(composed_home.clone()), "node-1", "panel-a").expect("scope a");
    let mut roots_a = ConversationAssetRoots::for_panel(Some(temp.path().to_path_buf()));
    roots_a.panel_upload = Some(scope_a);
    assert!(resolve_asset_with_home(&AssetRef::new(&nfd_cur), &roots_a, Some(&composed_home)).is_ok());
    assert!(resolve_asset_with_home(&AssetRef::new(&nfd_old), &roots_a, Some(&composed_home)).is_ok());
}

#[cfg(unix)]
#[test]
fn hard_link_to_upload_in_another_allowed_root_follows_directory_rule() {
    use std::os::unix::fs::MetadataExt as _;

    use crate::conversation_assets::resolve::resolve_asset_with_home;
    use crate::conversation_assets::{ConversationAssetRoots, PanelUploadScope};

    let temp = TempDir::new().expect("tempdir");
    let home = temp.path().join("home");
    let work = temp.path().join("work");
    fs::create_dir_all(&home).expect("mkdir home");
    fs::create_dir_all(&work).expect("mkdir work");
    let dirs = setup_panel_a_uploads(&home);

    let upload_file = dirs.panel_a_path.join("55555555-5555-4555-8555-555555555555.png");
    fs::write(&upload_file, make_png(16, 16)).expect("write upload");

    // Place a hard link in panel B's working folder (same file inode, different directory).
    let hard_linked = work.join("hardlinked.png");
    fs::hard_link(&upload_file, &hard_linked).expect("hard_link");
    assert_eq!(
        fs::metadata(&upload_file).expect("stat upload").ino(),
        fs::metadata(&hard_linked).expect("stat hard link").ino()
    );

    let scope_b = PanelUploadScope::new(Some(dirs.root), Some(home.clone()), "node-1", "panel-b").expect("scope b");
    let mut roots_b = ConversationAssetRoots::for_panel(Some(work));
    roots_b.panel_upload = Some(scope_b);

    // Direct path inside panel A's upload directory is refused, while the hard link inside
    // panel B's allowed working directory resolves because isolation is by opened directory.
    assert_eq!(
        resolve_asset_with_home(&AssetRef::new(upload_file.display().to_string()), &roots_b, Some(&home)),
        Err(AssetResolveError::OutsideAllowedRoots)
    );
    assert!(resolve_asset_with_home(&AssetRef::new("hardlinked.png"), &roots_b, Some(&home)).is_ok());
}

#[cfg(unix)]
fn assert_extra_private_dir_refused_across_all_roots(work: &std::path::Path) {
    use crate::conversation_assets::ConversationAssetRoots;
    use crate::conversation_assets::resolve::resolve_asset_with_extra_private_dir;

    let opaque_tree = work.join("opaque-alias");
    let opaque_leaf_dir = opaque_tree.join("nested");
    let normal_dir = work.join("normal");
    fs::create_dir_all(&opaque_leaf_dir).expect("mkdir opaque");
    fs::create_dir_all(&normal_dir).expect("mkdir normal");
    let opaque_png = opaque_leaf_dir.join("pic.png");
    let normal_png = normal_dir.join("ok.png");
    fs::write(&opaque_png, make_png(12, 12)).expect("write opaque");
    fs::write(&normal_png, make_png(12, 12)).expect("write normal");

    let cwd_roots = ConversationAssetRoots::for_panel(Some(work.to_path_buf()));
    assert_eq!(
        resolve_asset_with_extra_private_dir(
            &AssetRef::new("opaque-alias/nested/pic.png"),
            &cwd_roots,
            None,
            &opaque_tree,
        ),
        Err(AssetResolveError::OutsideAllowedRoots)
    );
    assert!(
        resolve_asset_with_extra_private_dir(&AssetRef::new("normal/ok.png"), &cwd_roots, None, &opaque_tree).is_ok()
    );

    let inside_roots = ConversationAssetRoots::for_panel(Some(opaque_leaf_dir));
    assert_eq!(
        resolve_asset_with_extra_private_dir(&AssetRef::new("pic.png"), &inside_roots, None, &opaque_tree),
        Err(AssetResolveError::OutsideAllowedRoots)
    );

    let opaque_ref = AssetRef::new(opaque_png.display().to_string());
    let mut output_roots = ConversationAssetRoots::default();
    output_roots.agent_output_dirs.push(work.to_path_buf());
    let mut attached_roots = ConversationAssetRoots::default();
    attached_roots.attached_files.push(opaque_png);
    let mut sent_roots = ConversationAssetRoots::default();
    sent_roots.agent_sent_files.push(opaque_ref.clone());

    for roots in [output_roots, attached_roots, sent_roots] {
        assert_eq!(
            resolve_asset_with_extra_private_dir(&opaque_ref, &roots, None, &opaque_tree),
            Err(AssetResolveError::OutsideAllowedRoots)
        );
    }
}

#[cfg(unix)]
#[test]
fn private_upload_tree_identity_guard_refuses_symlink_ancestors_and_test_double_alias() {
    use crate::conversation_assets::resolve::resolve_asset_with_home;
    use crate::conversation_assets::{ConversationAssetRoots, PanelUploadScope};
    use crate::sync::panel_upload::OLD_UPLOADS;

    let temp = TempDir::new().expect("tempdir");
    let home = temp.path().join("home");
    let work = temp.path().join("work");
    fs::create_dir_all(&home).expect("mkdir home");
    fs::create_dir_all(&work).expect("mkdir work");
    let dirs = setup_panel_a_uploads(&home);

    let cur_file = "66666666-6666-4666-8666-666666666666.png";
    let old_file = "77777777-7777-4777-8777-777777777777.png";
    fs::write(dirs.panel_a_path.join(cur_file), make_png(16, 16)).expect("write cur upload");
    fs::write(dirs.old_panel_a_path.join(old_file), make_png(16, 16)).expect("write old upload");

    let rel_root_target = dirs.root.strip_prefix(&home).expect("upload root below home");
    std::os::unix::fs::symlink(rel_root_target, home.join("rel-alias-cur")).expect("rel symlink cur");
    std::os::unix::fs::symlink(OLD_UPLOADS, home.join("rel-alias-old")).expect("rel symlink old");
    std::os::unix::fs::symlink(&dirs.root, home.join("abs-alias-cur")).expect("abs symlink cur");
    std::os::unix::fs::symlink(&dirs.panel_a_path, home.join("sent-alias-panel-a")).expect("sent symlink");

    let scope_b = PanelUploadScope::new(Some(dirs.root), Some(home.clone()), "node-1", "panel-b").expect("scope b");
    let mut roots_home_b = ConversationAssetRoots::for_panel(Some(home.clone()));
    roots_home_b.panel_upload = Some(scope_b.clone());

    let node_dir = &dirs.node_dir;
    let panel_a_dir = &dirs.panel_a_dir;
    for raw in [
        format!("rel-alias-cur/{node_dir}/{panel_a_dir}/{cur_file}"),
        format!("{}/rel-alias-cur/{node_dir}/{panel_a_dir}/{cur_file}", home.display()),
        format!("rel-alias-old/{panel_a_dir}/{old_file}"),
        format!("{}/rel-alias-old/{panel_a_dir}/{old_file}", home.display()),
        format!("abs-alias-cur/{node_dir}/{panel_a_dir}/{cur_file}"),
    ] {
        assert_eq!(
            resolve_asset_with_home(&AssetRef::new(&raw), &roots_home_b, Some(&home)),
            Err(AssetResolveError::OutsideAllowedRoots),
            "symlinked ancestor {raw} must be refused"
        );
    }

    let mut roots_inside_panel_a = ConversationAssetRoots::for_panel(Some(dirs.panel_a_path));
    roots_inside_panel_a.panel_upload = Some(scope_b.clone());
    assert_eq!(
        resolve_asset_with_home(&AssetRef::new(cur_file), &roots_inside_panel_a, Some(&home)),
        Err(AssetResolveError::OutsideAllowedRoots)
    );

    let sent_via_alias = home.join("sent-alias-panel-a").join(cur_file);
    let mut roots_sent_b = ConversationAssetRoots::for_panel(Some(work.clone()));
    roots_sent_b.panel_upload = Some(scope_b);
    roots_sent_b.agent_sent_files = vec![AssetRef::new(sent_via_alias.display().to_string())];
    assert_eq!(
        resolve_asset_with_home(
            &AssetRef::new(sent_via_alias.display().to_string()),
            &roots_sent_b,
            Some(&home),
        ),
        Err(AssetResolveError::OutsideAllowedRoots)
    );

    assert_extra_private_dir_refused_across_all_roots(&work);
}

#[cfg(unix)]
#[test]
fn own_upload_behind_symlinked_home_and_cache_resolves_and_isolates_other_panel() {
    use crate::conversation_assets::resolve::resolve_asset_with_home;
    use crate::conversation_assets::{ConversationAssetRoots, PanelUploadScope};
    use crate::sync::panel_upload::{node_folder, panel_folder, upload_root};

    let temp = TempDir::new().expect("tempdir");
    let real_home = temp.path().join("disk-home");
    let real_cache = temp.path().join("disk-cache");
    fs::create_dir_all(&real_home).expect("mkdir real home");
    fs::create_dir_all(&real_cache).expect("mkdir real cache");

    let home_link = temp.path().join("home-link");
    std::os::unix::fs::symlink(&real_home, &home_link).expect("symlink home");

    let root = upload_root(&home_link, None);
    let cache_link = root.parent().and_then(std::path::Path::parent).expect("cache dir");
    fs::create_dir_all(cache_link.parent().expect("cache parent")).expect("mkdir cache parent");
    std::os::unix::fs::symlink(&real_cache, cache_link).expect("symlink cache");

    let node_dir = node_folder("node-1").expect("node folder");
    let panel_a_dir = panel_folder("node-1", "panel-a").expect("panel a folder");
    let panel_a_path = root.join(&node_dir).join(&panel_a_dir);
    fs::create_dir_all(root.parent().expect("horizon dir")).expect("mkdir horizon");
    for private_dir in [&root, &root.join(&node_dir), &panel_a_path] {
        create_private_upload_dir(private_dir);
    }

    let file_name = "88888888-8888-4888-8888-888888888888.png";
    fs::write(panel_a_path.join(file_name), make_png(16, 16)).expect("write upload");

    let rel_from_home = panel_a_path
        .join(file_name)
        .strip_prefix(&home_link)
        .expect("upload path under symlinked home")
        .to_path_buf();
    let tilde_path = format!("~/{}", rel_from_home.display());
    let abs_via_links = panel_a_path.join(file_name).display().to_string();

    let scope_a =
        PanelUploadScope::new(Some(root.clone()), Some(home_link.clone()), "node-1", "panel-a").expect("scope a");
    let mut roots_a = ConversationAssetRoots::for_panel(Some(home_link.clone()));
    roots_a.panel_upload = Some(scope_a);
    assert!(resolve_asset_with_home(&AssetRef::new(&tilde_path), &roots_a, Some(&home_link)).is_ok());
    assert!(resolve_asset_with_home(&AssetRef::new(&abs_via_links), &roots_a, Some(&home_link)).is_ok());

    let scope_b = PanelUploadScope::new(Some(root), Some(home_link.clone()), "node-1", "panel-b").expect("scope b");
    let mut roots_b = ConversationAssetRoots::for_panel(Some(home_link.clone()));
    roots_b.panel_upload = Some(scope_b);
    for raw in [&tilde_path, &abs_via_links] {
        assert_eq!(
            resolve_asset_with_home(&AssetRef::new(raw), &roots_b, Some(&home_link)),
            Err(AssetResolveError::OutsideAllowedRoots)
        );
    }
}

#[test]
fn default_agent_output_dirs_scopes_each_agent_kind_to_non_credential_subdirs() {
    use crate::conversation_assets::{PanelConversationAssetSource, agent_output_dirs_from_roots};

    let tmp = TempDir::new().expect("tempdir");
    let home = tmp.path();

    assert!(agent_output_dirs_from_roots(PanelKind::Agy, None, None, None).is_empty());
    assert!(agent_output_dirs_from_roots(PanelKind::Shell, Some(home), None, None).is_empty());
    assert!(agent_output_dirs_from_roots(PanelKind::Ssh, Some(home), None, None).is_empty());

    let agy_dirs = agent_output_dirs_from_roots(PanelKind::Agy, Some(home), None, None);
    assert_eq!(
        agy_dirs,
        vec![
            home.join(".gemini/antigravity-cli/brain"),
            home.join(".gemini/antigravity-cli/scratch"),
            home.join(".gemini/antigravity-cli/media_cas"),
            home.join(".gemini/tmp"),
        ]
    );
    let claude_dirs = agent_output_dirs_from_roots(PanelKind::Claude, Some(home), None, None);
    assert_eq!(
        claude_dirs,
        vec![
            home.join(".claude/image-cache"),
            home.join(".claude/paste-cache"),
            home.join(".claude/downloads"),
        ]
    );
    let codex_dirs = agent_output_dirs_from_roots(PanelKind::Codex, Some(home), None, None);
    assert_eq!(
        codex_dirs,
        vec![
            home.join(".codex/generated_images"),
            home.join(".codex/attachments"),
            home.join(".codex/cache"),
            home.join(".codex/.tmp"),
        ]
    );

    // Artifact inside the agent's brain folder resolves, while credential files in the root
    // agent config folder stay outside allowed roots.
    let brain_scratch = home.join(".gemini/antigravity-cli/brain/session-1/scratch");
    fs::create_dir_all(&brain_scratch).expect("mkdir brain scratch");
    let shot = brain_scratch.join("capture.png");
    fs::write(&shot, make_png(16, 12)).expect("write shot");
    let creds = home.join(".gemini/oauth_creds.json");
    fs::write(&creds, b"{\"token\":\"secret\"}").expect("write creds");

    let doc = horizon_conversation::ConversationDocument::default();
    let local_source = PanelConversationAssetSource::local(None, Vec::new()).with_agent_output_dirs(agy_dirs.clone());
    let roots = local_source.roots_for_document(&doc);
    assert!(resolve_asset(&AssetRef::new(shot.display().to_string()), &roots).is_ok());
    assert_eq!(
        resolve_asset(&AssetRef::new(creds.display().to_string()), &roots),
        Err(AssetResolveError::OutsideAllowedRoots)
    );

    // Disallowed (transient/mirror) sources ignore agent_output_dirs completely.
    let disallowed = PanelConversationAssetSource::disallowed().with_agent_output_dirs(agy_dirs);
    assert!(disallowed.agent_output_dirs.is_empty());
    assert_eq!(
        resolve_asset(
            &AssetRef::new(shot.display().to_string()),
            &disallowed.roots_for_document(&doc)
        ),
        Err(AssetResolveError::OutsideAllowedRoots)
    );
}

#[test]
fn agent_output_dirs_honors_claude_config_dir_and_codex_home_overrides() {
    use std::path::Path;

    use crate::conversation_assets::{PanelConversationAssetSource, agent_output_dirs_from_roots};

    let tmp = TempDir::new().expect("tempdir");
    let home = tmp.path().join("home");
    let custom_claude = tmp.path().join("custom-claude");
    let custom_codex = tmp.path().join("custom-codex");

    assert_eq!(
        agent_output_dirs_from_roots(PanelKind::Claude, Some(&home), Some(&custom_claude), None),
        vec![
            custom_claude.join("image-cache"),
            custom_claude.join("paste-cache"),
            custom_claude.join("downloads"),
        ]
    );
    let custom_codex_dirs = agent_output_dirs_from_roots(PanelKind::Codex, Some(&home), None, Some(&custom_codex));
    assert_eq!(
        custom_codex_dirs,
        vec![
            custom_codex.join("generated_images"),
            custom_codex.join("attachments"),
            custom_codex.join("cache"),
            custom_codex.join(".tmp"),
        ]
    );
    assert!(
        agent_output_dirs_from_roots(PanelKind::Claude, Some(&home), Some(Path::new("rel/claude")), None).is_empty()
    );
    assert!(agent_output_dirs_from_roots(PanelKind::Codex, Some(&home), None, Some(Path::new("rel/codex"))).is_empty());

    let codex_images = custom_codex.join("generated_images");
    fs::create_dir_all(&codex_images).expect("mkdir codex images");
    let codex_shot = codex_images.join("diagram.png");
    fs::write(&codex_shot, make_png(16, 12)).expect("write codex shot");
    let codex_auth = custom_codex.join("auth.json");
    fs::write(&codex_auth, b"{\"token\":\"secret\"}").expect("write codex auth");

    let doc = horizon_conversation::ConversationDocument::default();
    let codex_roots = PanelConversationAssetSource::local(None, Vec::new())
        .with_agent_output_dirs(custom_codex_dirs)
        .roots_for_document(&doc);
    assert!(resolve_asset(&AssetRef::new(codex_shot.display().to_string()), &codex_roots).is_ok());
    assert_eq!(
        resolve_asset(&AssetRef::new(codex_auth.display().to_string()), &codex_roots),
        Err(AssetResolveError::OutsideAllowedRoots)
    );
}
