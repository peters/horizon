use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::Path;
use std::time::{Duration, Instant};

use horizon_conversation::AssetRef;
use tempfile::TempDir;

use super::super::resolve::{open_resolved_asset_with_hook, resolve_asset_with_home};
use super::super::{
    AssetResolveError, ConversationAssetRoots, ImageLoadFailure, MAX_CONVERSATION_ASSET_BYTES, map_resolve_error,
    resolve_asset,
};
use super::make_png;

/// Run `asset` against `roots` twice: once with `outside_file` absent and once with it
/// present, asserting the exact same error, failure class, and user-facing label.
fn assert_no_oracle_refused(
    asset: &AssetRef,
    roots: &ConversationAssetRoots,
    home_dir: Option<&Path>,
    outside_file: &Path,
) {
    let _ = fs::remove_file(outside_file);
    assert!(!outside_file.exists(), "outside file should start absent");
    let err_absent =
        resolve_asset_with_home(asset, roots, home_dir).expect_err("path must be refused when outside file is absent");
    let fail_absent = map_resolve_error(err_absent);
    assert_eq!(fail_absent, ImageLoadFailure::Refused, "asset={}", asset.as_str());
    assert_eq!(fail_absent.label(), "File refused");
    assert!(!fail_absent.allows_open());

    if let Some(parent) = outside_file.parent() {
        fs::create_dir_all(parent).expect("create outside parent");
    }
    fs::write(outside_file, make_png(8, 8)).expect("write outside file");
    let err_present =
        resolve_asset_with_home(asset, roots, home_dir).expect_err("path must be refused when outside file is present");
    let fail_present = map_resolve_error(err_present);

    assert_eq!(
        err_absent,
        err_present,
        "error must not depend on outside file existence for {}",
        asset.as_str()
    );
    assert_eq!(fail_absent, fail_present);
    assert_eq!(fail_absent.label(), fail_present.label());

    let _ = fs::remove_file(outside_file);
}

#[test]
fn resolves_files_inside_cwd_attached_files_and_agent_output_dirs() {
    let tmp = TempDir::new().expect("tempdir");
    let cwd = tmp.path().join("project");
    let uploads = tmp.path().join("uploads");
    let agent_out = tmp.path().join("agent-cache");
    fs::create_dir_all(cwd.join("out")).expect("cwd");
    fs::create_dir_all(&uploads).expect("uploads");
    fs::create_dir_all(&agent_out).expect("agent_out");

    let rel_file = cwd.join("out/tide.png");
    let attached_file = uploads.join("pasted.png");
    let agent_file = agent_out.join("chart.png");
    let png = make_png(16, 12);
    fs::write(&rel_file, &png).expect("write rel");
    fs::write(&attached_file, &png).expect("write attached");
    fs::write(&agent_file, &png).expect("write agent");

    let roots = ConversationAssetRoots {
        panel_cwd: Some(cwd),
        attached_files: vec![attached_file.clone()],
        agent_output_dirs: vec![agent_out],
        ..ConversationAssetRoots::default()
    };

    let resolved_rel = resolve_asset(&AssetRef::new("out/tide.png"), &roots).expect("relative in cwd");
    assert_eq!(resolved_rel.canonical_path, fs::canonicalize(&rel_file).expect("canon"));
    assert_eq!(resolved_rel.byte_len, png.len() as u64);

    let resolved_att =
        resolve_asset(&AssetRef::new(attached_file.to_string_lossy().into_owned()), &roots).expect("attached");
    assert_eq!(
        resolved_att.canonical_path,
        fs::canonicalize(&attached_file).expect("canon")
    );

    let resolved_agent =
        resolve_asset(&AssetRef::new(agent_file.to_string_lossy().into_owned()), &roots).expect("agent dir");
    assert_eq!(
        resolved_agent.canonical_path,
        fs::canonicalize(&agent_file).expect("canon")
    );
}

#[test]
fn refuses_traversal_symlink_escape_urls_control_bidi_and_huge_files() {
    let tmp = TempDir::new().expect("tempdir");
    let cwd = tmp.path().join("project");
    let outside = tmp.path().join("outside");
    fs::create_dir_all(&cwd).expect("cwd");
    fs::create_dir_all(&outside).expect("outside");

    let secret = outside.join("secret.png");
    fs::write(&secret, make_png(8, 8)).expect("write secret");

    let roots = ConversationAssetRoots::for_panel(Some(cwd.clone()));

    assert_eq!(
        resolve_asset(&AssetRef::new("../outside/secret.png"), &roots),
        Err(AssetResolveError::OutsideAllowedRoots)
    );

    #[cfg(unix)]
    {
        let link = cwd.join("escape.png");
        std::os::unix::fs::symlink(&secret, &link).expect("symlink");
        assert_eq!(
            resolve_asset(&AssetRef::new("escape.png"), &roots),
            Err(AssetResolveError::OutsideAllowedRoots)
        );
    }

    for url in [
        "http://example.com/a.png",
        "https://example.com/a.png",
        "file:///etc/passwd",
        "data:image/png;base64,AAAA",
        "//server/share/a.png",
        "\\\\server\\share\\a.png",
    ] {
        assert_eq!(
            resolve_asset(&AssetRef::new(url), &roots),
            Err(AssetResolveError::NetworkOrUrlRefused),
            "url {url}"
        );
    }

    for bad in [
        "",
        "a\x00b.png",
        "a\nb.png",
        "a\u{202E}gnp.png",
        "a\u{200B}.png",
        "a\u{FEFF}.png",
    ] {
        assert_eq!(
            resolve_asset(&AssetRef::new(bad), &roots),
            Err(AssetResolveError::InvalidSyntax),
            "bad {bad:?}"
        );
    }

    let sub = cwd.join("subdir");
    fs::create_dir_all(&sub).expect("subdir");
    assert_eq!(
        resolve_asset(&AssetRef::new("subdir"), &roots),
        Err(AssetResolveError::NotRegularFile)
    );

    assert_eq!(
        resolve_asset(&AssetRef::new("missing.png"), &roots),
        Err(AssetResolveError::Missing)
    );

    let huge = cwd.join("huge.png");
    let f = File::create(&huge).expect("create huge");
    f.set_len(MAX_CONVERSATION_ASSET_BYTES + 1).expect("set_len");
    drop(f);
    assert_eq!(
        resolve_asset(&AssetRef::new("huge.png"), &roots),
        Err(AssetResolveError::TooLarge {
            bytes: MAX_CONVERSATION_ASSET_BYTES + 1,
            max_bytes: MAX_CONVERSATION_ASSET_BYTES,
        })
    );
}

#[cfg(unix)]
#[test]
fn no_oracle_symlinked_directory_inside_root_pointing_outside() {
    let tmp = TempDir::new().expect("tempdir");
    let cwd = tmp.path().join("workspace");
    let outside = tmp.path().join("outside");
    let outside_nested = outside.join("nested");
    fs::create_dir_all(&cwd).expect("mkdir cwd");
    fs::create_dir_all(&outside_nested).expect("mkdir outside/nested");

    // Relative symlinked directory pointing outside.
    std::os::unix::fs::symlink("../outside/nested", cwd.join("rel-link")).expect("rel symlink");
    // Absolute symlinked directory pointing outside.
    std::os::unix::fs::symlink(&outside_nested, cwd.join("abs-link")).expect("abs symlink");

    let roots = ConversationAssetRoots::for_panel(Some(cwd));

    // `link/x.png` where x.png is inside outside/nested
    let nested_x = outside_nested.join("x.png");
    assert_no_oracle_refused(&AssetRef::new("rel-link/x.png"), &roots, None, &nested_x);
    assert_no_oracle_refused(&AssetRef::new("abs-link/x.png"), &roots, None, &nested_x);

    // `link/../x.png` where kernel `..` after following link resolves to outside/x.png
    let parent_x = outside.join("x.png");
    assert_no_oracle_refused(&AssetRef::new("rel-link/../x.png"), &roots, None, &parent_x);
    assert_no_oracle_refused(&AssetRef::new("abs-link/../x.png"), &roots, None, &parent_x);
}

#[cfg(unix)]
#[test]
fn no_oracle_file_symlink_pointing_outside() {
    let tmp = TempDir::new().expect("tempdir");
    let cwd = tmp.path().join("workspace");
    let outside = tmp.path().join("outside");
    fs::create_dir_all(&cwd).expect("mkdir cwd");
    fs::create_dir_all(&outside).expect("mkdir outside");

    let secret = outside.join("secret.png");
    std::os::unix::fs::symlink("../outside/secret.png", cwd.join("rel-file-link.png")).expect("rel symlink");
    std::os::unix::fs::symlink(&secret, cwd.join("abs-file-link.png")).expect("abs symlink");

    let roots = ConversationAssetRoots::for_panel(Some(cwd));
    assert_no_oracle_refused(&AssetRef::new("rel-file-link.png"), &roots, None, &secret);
    assert_no_oracle_refused(&AssetRef::new("abs-file-link.png"), &roots, None, &secret);
}

#[cfg(unix)]
#[test]
fn no_oracle_symlink_chain_of_two_and_of_forty_links() {
    let tmp = TempDir::new().expect("tempdir");
    let cwd = tmp.path().join("workspace");
    let outside = tmp.path().join("outside");
    fs::create_dir_all(&cwd).expect("mkdir cwd");
    fs::create_dir_all(&outside).expect("mkdir outside");
    let secret = outside.join("secret.png");

    // Chain of 2 links escaping outside: a -> b -> ../outside/secret.png
    std::os::unix::fs::symlink("../outside/secret.png", cwd.join("b.png")).expect("link b");
    std::os::unix::fs::symlink("b.png", cwd.join("a.png")).expect("link a");

    // Chain of 40 links inside root pointing to an outside target at the end.
    std::os::unix::fs::symlink("../outside/secret.png", cwd.join("c40.png")).expect("link c40");
    for idx in (1..40).rev() {
        let name = format!("c{idx}.png");
        let next = format!("c{}.png", idx + 1);
        std::os::unix::fs::symlink(next, cwd.join(name)).expect("chain link");
    }

    // Chain of 40 links staying inside root must also be refused by the hop limit.
    let inside_target = cwd.join("inside-target.png");
    fs::write(&inside_target, make_png(8, 8)).expect("write inside");
    std::os::unix::fs::symlink("inside-target.png", cwd.join("i40.png")).expect("link i40");
    for idx in (1..40).rev() {
        let name = format!("i{idx}.png");
        let next = format!("i{}.png", idx + 1);
        std::os::unix::fs::symlink(next, cwd.join(name)).expect("inside chain link");
    }

    let roots = ConversationAssetRoots::for_panel(Some(cwd));
    assert_no_oracle_refused(&AssetRef::new("a.png"), &roots, None, &secret);
    assert_no_oracle_refused(&AssetRef::new("c1.png"), &roots, None, &secret);
    assert_eq!(
        resolve_asset(&AssetRef::new("i1.png"), &roots),
        Err(AssetResolveError::OutsideAllowedRoots)
    );
}

#[cfg(unix)]
#[test]
fn no_oracle_dangling_symlink_chain() {
    let tmp = TempDir::new().expect("tempdir");
    let cwd = tmp.path().join("workspace");
    let outside = tmp.path().join("outside");
    fs::create_dir_all(&cwd).expect("mkdir cwd");
    fs::create_dir_all(&outside).expect("mkdir outside");

    let target = outside.join("eventually-created.png");
    std::os::unix::fs::symlink(&target, cwd.join("step2.png")).expect("step2");
    std::os::unix::fs::symlink("step2.png", cwd.join("step1.png")).expect("step1");

    let roots = ConversationAssetRoots::for_panel(Some(cwd));
    assert_no_oracle_refused(&AssetRef::new("step1.png"), &roots, None, &target);
}

#[cfg(unix)]
#[test]
fn no_oracle_absolute_symlink_target_always_refused() {
    let tmp = TempDir::new().expect("tempdir");
    let cwd = tmp.path().join("workspace");
    let outside = tmp.path().join("outside");
    fs::create_dir_all(&cwd).expect("mkdir cwd");
    fs::create_dir_all(&outside).expect("mkdir outside");

    let inside_real = cwd.join("real.png");
    fs::write(&inside_real, make_png(8, 8)).expect("write real");
    let outside_target = outside.join("target.png");

    // Absolute symlink to outside target.
    std::os::unix::fs::symlink(&outside_target, cwd.join("abs-out.png")).expect("abs-out");
    // Absolute symlink even to an inside target is refused by the single rule.
    std::os::unix::fs::symlink(&inside_real, cwd.join("abs-in.png")).expect("abs-in");

    let roots = ConversationAssetRoots::for_panel(Some(cwd));
    assert_no_oracle_refused(&AssetRef::new("abs-out.png"), &roots, None, &outside_target);
    assert_eq!(
        resolve_asset(&AssetRef::new("abs-in.png"), &roots),
        Err(AssetResolveError::OutsideAllowedRoots)
    );
}

#[cfg(unix)]
#[test]
fn relative_symlink_pointing_back_inside_root_is_allowed() {
    let tmp = TempDir::new().expect("tempdir");
    let cwd = tmp.path().join("workspace");
    let sub = cwd.join("a/b");
    fs::create_dir_all(&sub).expect("mkdir a/b");

    let target = cwd.join("real.png");
    let png = make_png(16, 16);
    fs::write(&target, &png).expect("write real");

    // Relative link inside nested subdir pointing back inside root.
    std::os::unix::fs::symlink("../../real.png", sub.join("back.png")).expect("back link");
    // Two-hop relative link inside root.
    std::os::unix::fs::symlink("a/b/back.png", cwd.join("hop.png")).expect("hop link");

    let roots = ConversationAssetRoots::for_panel(Some(cwd));
    let canon_target = fs::canonicalize(&target).expect("canon");

    let r1 = resolve_asset(&AssetRef::new("a/b/back.png"), &roots).expect("back.png allowed");
    assert_eq!(r1.canonical_path, canon_target);
    assert_eq!(r1.byte_len, png.len() as u64);

    let r2 = resolve_asset(&AssetRef::new("hop.png"), &roots).expect("hop.png allowed");
    assert_eq!(r2.canonical_path, canon_target);
}

#[test]
fn no_oracle_dotdot_forms() {
    let tmp = TempDir::new().expect("tempdir");
    let cwd = tmp.path().join("workspace");
    let sub = cwd.join("sub");
    let outside = tmp.path().join("outside");
    fs::create_dir_all(&sub).expect("mkdir sub");
    fs::create_dir_all(&outside).expect("mkdir outside");

    let inside = cwd.join("ok.png");
    fs::write(&inside, make_png(8, 8)).expect("write inside");
    let secret = outside.join("secret.png");

    let roots = ConversationAssetRoots::for_panel(Some(cwd.clone()));

    // Inside root `sub/../ok.png` stays inside root and resolves.
    let resolved = resolve_asset(&AssetRef::new("sub/../ok.png"), &roots).expect("sub/../ok.png");
    assert_eq!(resolved.canonical_path, fs::canonicalize(&inside).expect("canon"));

    // Outside forms must give identical Refused whether secret exists or not.
    for raw in [
        "../outside/secret.png",
        "sub/../../outside/secret.png",
        "missing_sub/../../outside/secret.png",
        &format!("{}/../outside/secret.png", cwd.display()),
    ] {
        assert_no_oracle_refused(&AssetRef::new(raw), &roots, None, &secret);
    }
}

#[cfg(unix)]
#[test]
fn toctou_symlink_swap_and_inode_swap_between_check_and_open_are_refused() {
    let tmp = TempDir::new().expect("tempdir");
    let cwd = tmp.path().join("workspace");
    let outside = tmp.path().join("outside");
    fs::create_dir_all(&cwd).expect("mkdir cwd");
    fs::create_dir_all(&outside).expect("mkdir outside");

    let secret = outside.join("secret.png");
    fs::write(&secret, make_png(8, 8)).expect("write secret");
    let roots = ConversationAssetRoots::for_panel(Some(cwd.clone()));

    // Case 1: regular file swapped with a symlink to outside right before openat.
    let victim = cwd.join("victim.png");
    fs::write(&victim, make_png(8, 8)).expect("write victim");
    let victim_swap = victim.clone();
    let secret_swap = secret.clone();
    let err = open_resolved_asset_with_hook(&AssetRef::new("victim.png"), &roots, None, &|| {
        fs::remove_file(&victim_swap).expect("remove victim");
        std::os::unix::fs::symlink(&secret_swap, &victim_swap).expect("swap with symlink");
    })
    .expect_err("TOCTOU symlink swap must be refused");
    assert_eq!(err, AssetResolveError::OutsideAllowedRoots);
    assert_eq!(map_resolve_error(err), ImageLoadFailure::Refused);

    // Case 2: regular file replaced with a different inode right before openat.
    let swapped = cwd.join("swapped.png");
    fs::write(&swapped, make_png(8, 8)).expect("write swapped");
    let swapped_path = swapped.clone();
    let replacement = cwd.join("replacement.png");
    fs::write(&replacement, make_png(12, 12)).expect("write replacement");
    let replacement_path = replacement.clone();
    let err2 = open_resolved_asset_with_hook(&AssetRef::new("swapped.png"), &roots, None, &|| {
        fs::rename(&replacement_path, &swapped_path).expect("replace file inode");
    })
    .expect_err("TOCTOU inode replacement must be refused");
    assert_eq!(err2, AssetResolveError::OutsideAllowedRoots);
    assert_eq!(map_resolve_error(err2), ImageLoadFailure::Refused);
}

#[cfg(unix)]
#[test]
fn error_kinds_permission_not_dir_name_too_long_and_loop_map_consistently() {
    use std::os::unix::fs::PermissionsExt as _;

    let tmp = TempDir::new().expect("tempdir");
    let cwd = tmp.path().join("workspace");
    fs::create_dir_all(&cwd).expect("mkdir cwd");

    let regular = cwd.join("regular.png");
    fs::write(&regular, make_png(8, 8)).expect("write regular");

    // Loop inside root: loop_a -> loop_b -> loop_a
    std::os::unix::fs::symlink("loop_b", cwd.join("loop_a")).expect("loop_a");
    std::os::unix::fs::symlink("loop_a", cwd.join("loop_b")).expect("loop_b");

    // Unreadable file inside root (skip permission check when running as root).
    let no_perm = cwd.join("secret_mode.png");
    fs::write(&no_perm, make_png(8, 8)).expect("write no_perm");
    fs::set_permissions(&no_perm, fs::Permissions::from_mode(0o000)).expect("chmod 000");

    let roots = ConversationAssetRoots::for_panel(Some(cwd.clone()));

    // Not a directory: traversing through a regular file maps to Refused.
    let err_notdir = resolve_asset(&AssetRef::new("regular.png/child.png"), &roots).expect_err("notdir");
    assert_eq!(map_resolve_error(err_notdir), ImageLoadFailure::Refused);
    assert_eq!(map_resolve_error(err_notdir).label(), "File refused");

    // Symlink loop maps to Refused.
    let err_loop = resolve_asset(&AssetRef::new("loop_a"), &roots).expect_err("loop");
    assert_eq!(err_loop, AssetResolveError::OutsideAllowedRoots);
    assert_eq!(map_resolve_error(err_loop), ImageLoadFailure::Refused);

    // Name too long (300-byte single path component exceeds NAME_MAX=255) maps to Refused.
    let long_name = format!("{}.png", "a".repeat(300));
    let err_long = resolve_asset(&AssetRef::new(&long_name), &roots).expect_err("nametoolong");
    assert_eq!(map_resolve_error(err_long), ImageLoadFailure::Refused);
    assert_eq!(map_resolve_error(err_long).label(), "File refused");

    // Permission denied maps to Refused (when non-root).
    if rustix::process::geteuid().as_raw() != 0 {
        let err_perm = resolve_asset(&AssetRef::new("secret_mode.png"), &roots).expect_err("perm");
        assert_eq!(err_perm, AssetResolveError::OutsideAllowedRoots);
        assert_eq!(map_resolve_error(err_perm), ImageLoadFailure::Refused);
    }

    let _ = fs::set_permissions(&no_perm, fs::Permissions::from_mode(0o600));
}

#[cfg(unix)]
#[test]
fn attached_and_agent_sent_sources_enforce_same_no_oracle_symlink_rule() {
    let tmp = TempDir::new().expect("tempdir");
    let fake_home = tmp.path().join("home");
    let cwd = tmp.path().join("workspace");
    let uploads = tmp.path().join("uploads");
    let sent_dir = fake_home.join("work/out");
    let outside = tmp.path().join("outside");
    fs::create_dir_all(&cwd).expect("mkdir cwd");
    fs::create_dir_all(&uploads).expect("mkdir uploads");
    fs::create_dir_all(&sent_dir).expect("mkdir sent_dir");
    fs::create_dir_all(&outside).expect("mkdir outside");

    let secret = outside.join("secret.png");

    // Attached source: symlink escaping uploads dir (existing or missing outside).
    let attached_escape = uploads.join("escape.png");
    std::os::unix::fs::symlink("../outside/secret.png", &attached_escape).expect("attached escape");
    // Attached source: missing file inside uploads dir returns Missing.
    let attached_missing = uploads.join("missing.png");

    // Agent-sent source: symlink chain escaping sent_dir (existing or missing outside).
    std::os::unix::fs::symlink(&secret, sent_dir.join("hop2.png")).expect("sent hop2");
    std::os::unix::fs::symlink("hop2.png", sent_dir.join("hop1.png")).expect("sent hop1");

    let mut roots = ConversationAssetRoots::for_panel(Some(cwd));
    roots.attached_files = vec![attached_escape.clone(), attached_missing.clone()];
    roots.agent_sent_files = vec![AssetRef::new("~/work/out/hop1.png")];

    assert_no_oracle_refused(
        &AssetRef::new(attached_escape.to_string_lossy().as_ref()),
        &roots,
        Some(&fake_home),
        &secret,
    );
    assert_no_oracle_refused(&AssetRef::new("~/work/out/hop1.png"), &roots, Some(&fake_home), &secret);
    assert_eq!(
        resolve_asset_with_home(
            &AssetRef::new(attached_missing.to_string_lossy().as_ref()),
            &roots,
            Some(&fake_home),
        ),
        Err(AssetResolveError::Missing)
    );
}

#[cfg(unix)]
#[test]
fn refuses_fifo_without_blocking() {
    let tmp = TempDir::new().expect("tempdir");
    let fifo = tmp.path().join("pipe.png");
    let status = match std::process::Command::new("mkfifo").arg(&fifo).status() {
        Ok(s) => s,
        Err(err) if err.kind() == ErrorKind::NotFound => return,
        Err(err) => panic!("mkfifo failed: {err}"),
    };
    assert!(status.success());

    let roots = ConversationAssetRoots::for_panel(Some(tmp.path().to_path_buf()));
    let mut best = Duration::MAX;
    for _ in 0..5 {
        let start = Instant::now();
        let res = resolve_asset(&AssetRef::new("pipe.png"), &roots);
        let elapsed = start.elapsed();
        assert_eq!(res, Err(AssetResolveError::NotRegularFile));
        best = best.min(elapsed);
    }
    assert!(
        best < Duration::from_secs(1),
        "FIFO check must not block (best={best:?})"
    );
}

fn make_sent_files_raw_doc(
    person_pic: &Path,
    tool_pic: &Path,
    quoted_tool_pic: &Path,
) -> horizon_conversation::reader::RawDocument {
    use horizon_conversation::reader::layout::QUOTE_BAR;
    use horizon_conversation::reader::{RawBlock, RawBlockContent, RawDocument, RawParagraph};

    RawDocument {
        has_conversation_form: true,
        blocks: vec![
            RawBlock {
                id: 1,
                content: RawBlockContent::Person {
                    paragraphs: vec![RawParagraph::plain(format!(
                        "› [image] {} (12KB)",
                        person_pic.display()
                    ))],
                },
            },
            RawBlock {
                id: 2,
                content: RawBlockContent::Tool {
                    name: "Bash".to_owned(),
                    argument: "cat output.log".to_owned(),
                    preview: "cat output.log".to_owned(),
                },
            },
            RawBlock {
                id: 3,
                content: RawBlockContent::Result {
                    plain_lines: vec![format!("› [image] {} (12KB)", tool_pic.display())],
                    raw_lines: Vec::new(),
                },
            },
            RawBlock {
                id: 4,
                content: RawBlockContent::Agent {
                    paragraphs: vec![
                        RawParagraph::plain("› [image] ~/work/out/wide-and-narrow.png (291KB)"),
                        RawParagraph::plain(format!("{QUOTE_BAR} › [image] {} (12KB)", quoted_tool_pic.display())),
                    ],
                    is_monospace: false,
                },
            },
        ],
        status: None,
        permission_prompt: None,
    }
}

#[test]
fn agent_sent_files_allows_agent_marker_outside_cwd_and_refuses_person_tool_quote_and_symlink_escape() {
    use horizon_conversation::collect_agent_sent_files;

    let tmp = TempDir::new().expect("tempdir");
    let fake_home = tmp.path().join("home");
    let cwd = tmp.path().join("workspace");
    let sent_dir = fake_home.join("work").join("out");
    let secret_dir = fake_home.join("secrets");
    fs::create_dir_all(&cwd).expect("mkdir cwd");
    fs::create_dir_all(&sent_dir).expect("mkdir sent_dir");
    fs::create_dir_all(&secret_dir).expect("mkdir secret_dir");

    let sent_pic = sent_dir.join("wide-and-narrow.png");
    let person_pic = secret_dir.join("person-only.png");
    let tool_pic = secret_dir.join("tool-only.png");
    let quoted_tool_pic = secret_dir.join("quoted-tool.png");
    let secret_target = secret_dir.join("private.png");
    let png = make_png(64, 32);
    for p in [&sent_pic, &person_pic, &tool_pic, &quoted_tool_pic, &secret_target] {
        fs::write(p, &png).expect("write png");
    }

    let raw = make_sent_files_raw_doc(&person_pic, &tool_pic, &quoted_tool_pic);
    let mut roots = ConversationAssetRoots::for_panel(Some(cwd));
    roots.agent_sent_files = collect_agent_sent_files(&raw);

    let resolved = resolve_asset_with_home(
        &AssetRef::new("~/work/out/wide-and-narrow.png"),
        &roots,
        Some(&fake_home),
    )
    .expect("agent-sent file outside cwd must resolve");
    assert_eq!(resolved.canonical_path, fs::canonicalize(&sent_pic).expect("canon"));

    for refused in [&person_pic, &tool_pic, &quoted_tool_pic] {
        let err = resolve_asset_with_home(
            &AssetRef::new(refused.to_string_lossy().as_ref()),
            &roots,
            Some(&fake_home),
        )
        .expect_err("non-agent-sent marker must be refused");
        assert_eq!(err, AssetResolveError::OutsideAllowedRoots);
    }

    assert_eq!(
        resolve_asset_with_home(
            &AssetRef::new("~otheruser/work/out/wide-and-narrow.png"),
            &roots,
            Some(&fake_home),
        ),
        Err(AssetResolveError::OutsideAllowedRoots)
    );

    #[cfg(unix)]
    {
        let symlink_escape = sent_dir.join("escape-link.png");
        std::os::unix::fs::symlink(&secret_target, &symlink_escape).expect("symlink");
        let mut link_roots = roots.clone();
        link_roots
            .agent_sent_files
            .push(AssetRef::new("~/work/out/escape-link.png"));
        assert_eq!(
            resolve_asset_with_home(
                &AssetRef::new("~/work/out/escape-link.png"),
                &link_roots,
                Some(&fake_home),
            ),
            Err(AssetResolveError::OutsideAllowedRoots)
        );
    }

    let mut dotdot_roots = roots;
    dotdot_roots
        .agent_sent_files
        .push(AssetRef::new("~/work/out/../../secrets/private.png"));
    assert_eq!(
        resolve_asset_with_home(
            &AssetRef::new("~/work/out/../../secrets/private.png"),
            &dotdot_roots,
            Some(&fake_home),
        ),
        Err(AssetResolveError::OutsideAllowedRoots)
    );
}

#[test]
fn agent_sent_files_refuses_marker_inside_quoted_tool_output_from_terminal_reader() {
    use horizon_conversation::{AgentKind, collect_agent_sent_files, reader};

    let tmp = TempDir::new().expect("tempdir");
    let fake_home = tmp.path().join("home");
    let cwd = tmp.path().join("workspace");
    let secret_dir = fake_home.join("secrets");
    fs::create_dir_all(&cwd).expect("mkdir cwd");
    fs::create_dir_all(&secret_dir).expect("mkdir secret_dir");

    let quoted_tool_pic = secret_dir.join("quoted-tool.png");
    fs::write(&quoted_tool_pic, make_png(64, 32)).expect("write png");

    let quoted_terminal = reader::TerminalLines::from_raw_lines(
        0,
        [
            "❯ Show log",
            "● Tool output:",
            &format!("  > › [image] {} (12KB)", quoted_tool_pic.display()),
        ],
    );
    let quoted_raw = reader::read(AgentKind::Claude, &quoted_terminal);
    let mut quoted_roots = ConversationAssetRoots::for_panel(Some(cwd));
    quoted_roots.agent_sent_files = collect_agent_sent_files(&quoted_raw);
    assert_eq!(
        resolve_asset_with_home(
            &AssetRef::new(quoted_tool_pic.to_string_lossy().as_ref()),
            &quoted_roots,
            Some(&fake_home),
        ),
        Err(AssetResolveError::OutsideAllowedRoots)
    );
}
