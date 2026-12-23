//! Pictures in the places that the panel file preview of the panel serves.

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use horizon_conversation::{AssetRef, ConversationDocument};
use tempfile::TempDir;

use super::super::resolve::open_resolved_asset_with_hook;
use super::super::{
    AssetResolveError, ConversationAssetRoots, ImageLoadFailure, PanelConversationAssetSource, PanelPlaceScope,
    map_resolve_error, resolve_asset,
};
use super::make_png;
use crate::sync::PanelFilePolicy;
use crate::sync::panel_upload::{node_folder, panel_folder, upload_root};

const NODE: &str = "node-1";
const PANEL: &str = "panel-1";

struct Fixture {
    _tmp: TempDir,
    /// The home folder of the policy.
    home: PathBuf,
    /// A place that the home does not serve.
    outside: PathBuf,
    roots: ConversationAssetRoots,
}

fn fixture() -> Fixture {
    let tmp = TempDir::new().expect("tempdir");
    let root = fs::canonicalize(tmp.path()).expect("canonical root");
    let (home, outside) = (root.join("home"), root.join("outside"));
    let cwd = home.join("repo-a");
    for dir in [&cwd, &outside, &home.join("repo-b-wt/task/.work")] {
        fs::create_dir_all(dir).expect("folder");
    }
    let policy = PanelFilePolicy::new(Some(home.clone()), None);
    let roots = PanelConversationAssetSource::local(Some(cwd), Vec::new())
        .with_places(Some(PanelPlaceScope::new(policy, NODE, PANEL)))
        .roots_for_document(&ConversationDocument::default());
    Fixture {
        _tmp: tmp,
        home,
        outside,
        roots,
    }
}

fn save(path: &Path) -> AssetRef {
    fs::create_dir_all(path.parent().expect("parent")).expect("folder");
    fs::write(path, make_png(8, 6)).expect("picture");
    asset(path)
}

fn asset(path: &Path) -> AssetRef {
    AssetRef::new(path.to_string_lossy())
}

#[test]
fn a_picture_in_the_worktree_of_another_repository_loads() {
    let fx = fixture();
    let file = fx.home.join("repo-b-wt/task/.work/out.png");
    let full = save(&file);
    for asset in [full.clone(), AssetRef::new("~/repo-b-wt/task/.work/out.png")] {
        let resolved = resolve_asset(&asset, &fx.roots).expect("served place");
        assert_eq!(resolved.canonical_path, file);
    }
    let without = ConversationAssetRoots {
        places: None,
        ..fx.roots
    };
    assert_eq!(
        resolve_asset(&full, &without),
        Err(AssetResolveError::OutsideAllowedRoots)
    );
}

#[test]
fn a_missing_picture_in_a_served_place_is_not_a_refusal() {
    let fx = fixture();
    for path in ["repo-b-wt/task/.work/gone.png", "repo-c/no/folder/gone.png"] {
        let err = resolve_asset(&asset(&fx.home.join(path)), &fx.roots).expect_err("missing");
        assert_eq!(err, AssetResolveError::Missing, "{path}");
        assert_eq!(map_resolve_error(err), ImageLoadFailure::Missing);
    }
}

#[test]
fn a_refused_place_gives_one_answer_for_a_file_and_for_no_file() {
    let fx = fixture();
    let node = upload_root(&fx.home, None).join(node_folder(NODE).expect("node"));
    let other_panel = node.join(panel_folder(NODE, "panel-2").expect("panel"));
    for file in [
        fx.home.join(".ssh/key.png"),
        fx.home.join(".config/gh/token.png"),
        fx.home.join(".horizon/state.png"),
        other_panel.join("private.png"),
        fx.outside.join("chart.png"),
    ] {
        let asset = asset(&file);
        let absent = resolve_asset(&asset, &fx.roots);
        save(&file);
        let present = resolve_asset(&asset, &fx.roots);
        assert_eq!(
            present,
            Err(AssetResolveError::OutsideAllowedRoots),
            "{}",
            file.display()
        );
        assert_eq!(absent, present, "{}", file.display());
    }
}

#[test]
fn a_symlink_loads_only_when_its_target_is_a_picture_in_a_served_place() {
    let fx = fixture();
    let task = fx.home.join("repo-b-wt/task");
    save(&fx.home.join("repo-c/chart.png"));
    save(&fx.home.join(".ssh/key.png"));
    save(&fx.outside.join("chart.png"));
    fs::write(fx.home.join("repo-c/notes.txt"), "notes").expect("notes");
    let link = |name: &str, target: PathBuf| {
        let link = task.join(name);
        symlink(target, &link).expect("symlink");
        asset(&link)
    };

    let served = link("served.png", fx.home.join("repo-c/chart.png"));
    let resolved = resolve_asset(&served, &fx.roots).expect("served target");
    assert_eq!(resolved.canonical_path, fx.home.join("repo-c/chart.png"));

    link("ssh", fx.home.join(".ssh"));
    for refused in [
        link("outside.png", fx.outside.join("chart.png")),
        link("credential.png", fx.home.join(".ssh/key.png")),
        link("text.png", fx.home.join("repo-c/notes.txt")),
        link("dangling.png", fx.outside.join("gone.png")),
        asset(&task.join("ssh/key.png")),
        asset(&task.join("ssh/gone.png")),
    ] {
        assert_eq!(
            resolve_asset(&refused, &fx.roots),
            Err(AssetResolveError::OutsideAllowedRoots),
            "{}",
            refused.as_str()
        );
    }
}

#[test]
fn other_files_and_parent_folders_stay_outside() {
    let fx = fixture();
    let task = fx.home.join("repo-b-wt/task");
    save(&task.join("chart.png"));
    for name in ["notes.md", "clip.mp4", "report.pdf"] {
        fs::write(task.join(name), "data").expect("file");
        assert_eq!(
            resolve_asset(&asset(&task.join(name)), &fx.roots),
            Err(AssetResolveError::OutsideAllowedRoots),
            "{name}"
        );
    }
    for path in ["../repo-b-wt/task/chart.png", "~/repo-a/../repo-b-wt/task/chart.png"] {
        assert_eq!(
            resolve_asset(&AssetRef::new(path), &fx.roots),
            Err(AssetResolveError::OutsideAllowedRoots),
            "{path}"
        );
    }
}

#[test]
fn a_file_that_becomes_a_symlink_before_the_open_is_refused() {
    let fx = fixture();
    let file = fx.home.join("repo-b-wt/task/chart.png");
    let picture = save(&file);
    let key = fx.home.join(".ssh/key.png");
    save(&key);
    let swap = || {
        fs::remove_file(&file).expect("remove");
        symlink(&key, &file).expect("symlink");
    };
    let result = open_resolved_asset_with_hook(&picture, &fx.roots, None, &swap);
    assert!(result.is_err(), "the swapped file must stay closed");
}

#[test]
fn a_mirror_source_never_gets_the_places() {
    let fx = fixture();
    let file = save(&fx.home.join("repo-b-wt/task/chart.png"));
    let source = PanelConversationAssetSource::disallowed().with_places(fx.roots.places.clone());
    assert_eq!(source, PanelConversationAssetSource::disallowed());
    let roots = source.roots_for_document(&ConversationDocument::default());
    assert_eq!(
        resolve_asset(&file, &roots),
        Err(AssetResolveError::OutsideAllowedRoots)
    );
}
