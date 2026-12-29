//! Copies of the pictures that the agent of a panel sent.

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use horizon_conversation::{AssetRef, ConversationDocument};
use rustix::process::getuid;
use tempfile::TempDir;

use super::super::kept::{KeepLimits, KeepOutcome, clean, keep_copy, kept_root};
use super::super::resolve::{open_resolved_asset_with_home, resolve_asset_with_home};
use super::super::{
    AssetResolveError, ConversationAssetRoots, MAX_CONVERSATION_ASSET_BYTES, PanelConversationAssetSource,
    PanelUploadScope, SentPictureKeeper,
};
use super::make_png;
use crate::agent_work::AgentSentPicture;
use crate::sync::panel_upload::upload_root;

const NODE: &str = "node-1";
const PANEL: &str = "panel-1";

struct Fixture {
    _tmp: TempDir,
    home: PathBuf,
    /// The folder of the agent, outside the working folder of the panel.
    work: PathBuf,
    root: PathBuf,
}

fn fixture() -> Fixture {
    let tmp = TempDir::new().expect("tempdir");
    let home = fs::canonicalize(tmp.path()).expect("canonical").join("home");
    let work = home.join("reef-wt/task");
    fs::create_dir_all(&work).expect("work");
    Fixture {
        _tmp: tmp,
        root: kept_root(&upload_root(&home, None)),
        home,
        work,
    }
}

impl Fixture {
    fn picture(&self, name: &str, width: u32) -> PathBuf {
        let path = self.work.join(name);
        fs::write(&path, make_png(width, 6)).expect("picture");
        path
    }

    fn keep(&self, path: &Path) -> KeepOutcome {
        keep_copy(&self.root, Some(&self.home), PANEL, path, 0)
    }

    fn keeper(&self) -> SentPictureKeeper {
        SentPictureKeeper::for_home(Some(&self.home)).with_limits(limits())
    }

    fn roots(&self, panel: &str, sent: &[&Path]) -> ConversationAssetRoots {
        let upload = PanelUploadScope::new(
            Some(upload_root(&self.home, None)),
            Some(self.home.clone()),
            NODE,
            panel,
        );
        let document = ConversationDocument {
            agent_sent_files: sent.iter().map(|path| asset(path)).collect(),
            ..ConversationDocument::default()
        };
        PanelConversationAssetSource::local(Some(self.home.join("gone-folder")), Vec::new())
            .with_panel_upload(upload)
            .roots_for_document(&document)
    }

    fn read(&self, path: &Path, roots: &ConversationAssetRoots) -> Result<Vec<u8>, AssetResolveError> {
        let mut opened = open_resolved_asset_with_home(&asset(path), roots, Some(&self.home), None)?;
        let mut data = Vec::new();
        std::io::Read::read_to_end(&mut opened.file, &mut data).expect("read");
        Ok(data)
    }

    /// The files of all panel folders.
    fn copies(&self) -> Vec<PathBuf> {
        let Ok(panels) = fs::read_dir(&self.root) else {
            return Vec::new();
        };
        panels
            .flat_map(|panel| fs::read_dir(panel.expect("panel").path()).expect("copies"))
            .map(|copy| copy.expect("copy").path())
            .collect()
    }
}

fn limits() -> KeepLimits {
    KeepLimits {
        min_free_bytes: 0,
        ..KeepLimits::default()
    }
}

fn asset(path: &Path) -> AssetRef {
    AssetRef::new(path.to_string_lossy())
}

fn sent(pictures: &[(&str, &Path)]) -> HashMap<String, Arc<Vec<AgentSentPicture>>> {
    let pictures = pictures
        .iter()
        .map(|(call, path)| AgentSentPicture {
            call: (*call).to_owned(),
            path: path.to_path_buf(),
        })
        .collect();
    HashMap::from([(PANEL.to_owned(), Arc::new(pictures))])
}

#[test]
fn a_sent_picture_still_loads_after_its_folder_moved() {
    let fx = fixture();
    let path = fx.picture("before.png", 8);
    fx.keeper().pass(&sent(&[("t1", &path)]));
    let original = fs::read(&path).expect("original");
    fs::rename(&fx.work, fx.home.join("archive")).expect("move");

    let roots = fx.roots(PANEL, &[&path]);
    assert_eq!(fx.read(&path, &roots).expect("copy"), original);
    let tilde = AssetRef::new("~/reef-wt/task/before.png");
    let opened = open_resolved_asset_with_home(&tilde, &roots, Some(&fx.home), None).expect("tilde path");
    assert!(opened.own_private_file);
    assert_eq!(opened.resolved.canonical_path.extension(), path.extension());
}

#[test]
fn the_original_comes_before_the_copy() {
    let fx = fixture();
    let path = fx.picture("chart.png", 8);
    assert!(matches!(fx.keep(&path), KeepOutcome::Written(_)));
    let newer = make_png(9, 6);
    fs::write(&path, &newer).expect("newer");
    let roots = fx.roots(PANEL, &[&path]);
    assert_eq!(fx.read(&path, &roots), Ok(newer));

    // A path that now has something else than a file is not a missing picture.
    fs::remove_file(&path).expect("remove");
    fs::create_dir(&path).expect("folder");
    assert_eq!(fx.read(&path, &roots), Err(AssetResolveError::NotRegularFile));
}

#[test]
fn a_copy_is_only_for_the_panel_and_the_path_that_the_agent_sent() {
    let fx = fixture();
    let path = fx.picture("chart.png", 8);
    assert!(matches!(fx.keep(&path), KeepOutcome::Written(_)));
    fs::remove_file(&path).expect("remove");
    let copy = fx.copies().remove(0);

    assert_eq!(
        fx.read(&path, &fx.roots("panel-2", &[&path])),
        Err(AssetResolveError::Missing)
    );
    assert!(fx.read(&path, &fx.roots(PANEL, &[])).is_err(), "not sent");
    let other_uid = {
        let roots = fx.roots(PANEL, &[&path]);
        let scope = roots.panel_upload.clone().expect("scope");
        ConversationAssetRoots {
            panel_upload: Some(scope.with_expected_uid(getuid().as_raw().wrapping_add(1))),
            ..roots
        }
    };
    assert_eq!(fx.read(&path, &other_uid), Err(AssetResolveError::Missing));
    // The path of the copy itself opens nothing, also when a conversation names it.
    let by_name = resolve_asset_with_home(&asset(&copy), &fx.roots("panel-2", &[&copy]), Some(&fx.home));
    assert_eq!(by_name, Err(AssetResolveError::OutsideAllowedRoots));
}

#[test]
fn only_a_picture_of_the_user_in_a_permitted_place_gets_a_copy() {
    let fx = fixture();
    let secret = fx.home.join(".ssh");
    fs::create_dir(&secret).expect("folder");
    fs::write(secret.join("key.png"), make_png(8, 6)).expect("secret picture");
    symlink(secret.join("key.png"), fx.work.join("link.png")).expect("symlink");
    fs::write(fx.work.join("text.png"), "not a picture").expect("text");
    fs::write(fx.work.join("notes.txt"), "notes").expect("notes");
    let large = fs::File::create(fx.work.join("large.png")).expect("large");
    large.set_len(MAX_CONVERSATION_ASSET_BYTES + 1).expect("length");

    for (path, reason) in [
        (secret.join("key.png"), "refused_place"),
        (fx.work.join("link.png"), "not_opened"),
        (fx.work.join("text.png"), "not_a_picture"),
        (fx.work.join("notes.txt"), "not_a_picture_path"),
        (fx.work.join("../task/text.png"), "not_a_picture_path"),
        (fx.work.join("large.png"), "not_opened"),
        (fx.work.join("gone.png"), "not_opened"),
    ] {
        assert_eq!(fx.keep(&path), KeepOutcome::Skipped(reason), "{}", path.display());
    }
    let path = fx.picture("chart.png", 8);
    let full = keep_copy(&fx.root, Some(&fx.home), PANEL, &path, u64::MAX);
    assert_eq!(full, KeepOutcome::Skipped("disk_almost_full"));
    assert!(fx.copies().is_empty());
}

#[test]
fn a_copy_is_private_and_follows_a_new_version() {
    let fx = fixture();
    let path = fx.picture("chart.png", 8);
    assert!(matches!(fx.keep(&path), KeepOutcome::Written(_)));
    assert_eq!(fx.keep(&path), KeepOutcome::Unchanged);
    let copies = fx.copies();
    assert_eq!(copies.len(), 1, "{copies:?}");
    let mode = |path: &Path| fs::metadata(path).expect("metadata").permissions().mode() & 0o777;
    assert_eq!(mode(&copies[0]), 0o600);
    assert_eq!(mode(copies[0].parent().expect("panel folder")), 0o700);
    assert_eq!(mode(&fx.root), 0o700);

    fs::write(&path, make_png(300, 200)).expect("new version");
    assert!(matches!(fx.keep(&path), KeepOutcome::Written(_)));
    assert_eq!(fs::read(&fx.copies()[0]).ok(), fs::read(&path).ok());
    assert_eq!(fx.copies().len(), 1);
}

#[test]
fn a_folder_that_other_users_can_open_gets_no_copy() {
    let fx = fixture();
    let path = fx.picture("chart.png", 8);
    fs::create_dir_all(&fx.root).expect("folder");
    fs::set_permissions(&fx.root, fs::Permissions::from_mode(0o755)).expect("mode");
    assert_eq!(fx.keep(&path), KeepOutcome::Skipped("no_private_folder"));
}

#[test]
fn a_pass_takes_the_newest_pictures_first_and_the_next_pass_continues() {
    let fx = fixture();
    let paths = [fx.picture("a.png", 8), fx.picture("b.png", 9), fx.picture("c.png", 10)];
    let mut keeper = fx.keeper().with_limits(KeepLimits {
        pass_pictures: 1,
        ..limits()
    });
    let log = sent(&[("t1", &paths[0]), ("t1", &paths[1]), ("t2", &paths[2])]);
    keeper.pass(&log);
    assert_eq!(fs::read(&fx.copies()[0]).ok(), fs::read(&paths[2]).ok());
    keeper.pass(&log);
    keeper.pass(&log);
    assert_eq!(fx.copies().len(), 3);

    // The keeper does not copy a picture again without a new call.
    for copy in fx.copies() {
        fs::remove_file(copy).expect("remove copy");
    }
    keeper.pass(&log);
    assert!(fx.copies().is_empty());
    keeper.pass(&sent(&[("t1", &paths[0]), ("t3", &paths[0])]));
    assert_eq!(fx.copies().len(), 1);
}

#[test]
fn old_copies_and_the_oldest_copies_above_the_limit_leave() {
    let fx = fixture();
    let day = Duration::from_hours(24);
    let now = SystemTime::now();
    for (name, width, age) in [("old.png", 8, 31), ("older.png", 9, 3), ("newer.png", 10, 1)] {
        let path = fx.picture(name, width);
        let before = fx.copies();
        assert!(matches!(fx.keep(&path), KeepOutcome::Written(_)));
        let copy = fx
            .copies()
            .into_iter()
            .find(|copy| !before.contains(copy))
            .expect("copy");
        let file = fs::File::options().write(true).open(copy).expect("copy");
        file.set_modified(now - day * age).expect("time");
    }
    let foreign = fx.copies()[0].with_file_name("keep.txt");
    fs::write(&foreign, "a file of another program").expect("foreign");

    clean(&fx.root, &limits(), now);
    assert_eq!(fx.copies().len(), 3, "the copy of 31 days left");
    let newest = fs::read(fx.work.join("newer.png")).expect("newest");
    let max_bytes = u64::try_from(newest.len()).expect("length");
    clean(&fx.root, &KeepLimits { max_bytes, ..limits() }, now);
    let left = fx.copies();
    assert_eq!(left.len(), 2, "{left:?}");
    assert!(foreign.exists());
    assert!(left.iter().any(|copy| fs::read(copy).ok().as_ref() == Some(&newest)));
    assert_eq!(fs::metadata(&foreign).expect("metadata").uid(), getuid().as_raw());
}
