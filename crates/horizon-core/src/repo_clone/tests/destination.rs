use std::fs;
use std::path::{Path, PathBuf};

use crate::repo_clone::{
    CloneSource, CloneTransport, DestinationError, DestinationState, MAX_NEW_PARENT_FOLDERS, check_destination,
    default_destination, suggest_clone_root,
};

#[test]
fn default_destination_joins_repo_name() {
    let source = CloneSource::from_parts("github.com", "acme", "parking-web", CloneTransport::Https).expect("source");
    let dest = default_destination(&source, Path::new("/work/repos"));
    assert_eq!(dest, PathBuf::from("/work/repos/parking-web"));
}

#[test]
fn suggest_clone_root_picks_most_common_checkout_parent() {
    let home = tempfile::tempdir().expect("temp home");
    let a = home.path().join("alpha");
    let b = home.path().join("beta");
    let parents = [a.as_path(), b.as_path(), b.as_path()];
    assert_eq!(suggest_clone_root(parents, home.path()), b);
}

#[test]
fn suggest_clone_root_falls_back_to_existing_standard_folder_then_home() {
    let home = tempfile::tempdir().expect("temp home");
    let empty: [&Path; 0] = [];
    assert_eq!(suggest_clone_root(empty, home.path()), home.path());

    let code = home.path().join("code");
    fs::create_dir(&code).expect("mkdir code");
    assert_eq!(suggest_clone_root(empty, home.path()), code);

    let github = home.path().join("github");
    fs::create_dir(&github).expect("mkdir github");
    assert_eq!(suggest_clone_root(empty, home.path()), github);
}

#[test]
fn check_destination_reports_free_empty_existing_checkout_and_occupied() {
    let root = tempfile::tempdir().expect("temp root");

    let free = root.path().join("parking-web");
    assert_eq!(check_destination(&free), Ok(DestinationState::Free));

    let one_level = root.path().join("org").join("parking-web");
    assert_eq!(check_destination(&one_level), Ok(DestinationState::Free));

    let empty = root.path().join("empty-dir");
    fs::create_dir(&empty).expect("mkdir empty");
    assert_eq!(check_destination(&empty), Ok(DestinationState::EmptyFolder));

    let checkout = root.path().join("existing-repo");
    fs::create_dir_all(checkout.join(".git")).expect("mkdir .git");
    fs::write(
        checkout.join(".git/config"),
        "[core]\n\trepositoryformatversion = 0\n[remote \"origin\"]\n\turl = https://github.com/acme/parking-web.git\n",
    )
    .expect("write config");
    let expected =
        CloneSource::from_parts("github.com", "acme", "parking-web", CloneTransport::Https).expect("expected");
    assert_eq!(
        check_destination(&checkout),
        Ok(DestinationState::ExistingCheckoutOf(expected))
    );

    let occupied_dir = root.path().join("occupied-dir");
    fs::create_dir(&occupied_dir).expect("mkdir occupied");
    fs::write(occupied_dir.join("notes.txt"), "hello").expect("write file");
    assert_eq!(check_destination(&occupied_dir), Ok(DestinationState::Occupied));

    let occupied_file = root.path().join("occupied-file");
    fs::write(&occupied_file, "hello").expect("write file");
    assert_eq!(check_destination(&occupied_file), Ok(DestinationState::Occupied));
}

#[test]
fn check_destination_refuses_invalid_paths_and_git_internal_paths() {
    let root = tempfile::tempdir().expect("temp root");

    assert_eq!(
        check_destination(Path::new("relative/repo")),
        Err(DestinationError::NotAbsolute)
    );
    assert_eq!(
        check_destination(&root.path().join("..").join("repo")),
        Err(DestinationError::InvalidName)
    );
    assert_eq!(
        check_destination(&root.path().join("-bad")),
        Err(DestinationError::InvalidName)
    );
    assert_eq!(
        check_destination(&root.path().join(".git")),
        Err(DestinationError::InsideGitDir)
    );
    assert_eq!(
        check_destination(&root.path().join("repo").join(".git").join("sub")),
        Err(DestinationError::InsideGitDir)
    );
    // A volume that ignores case opens the Git folder through `.GIT` too.
    assert_eq!(
        check_destination(&root.path().join(".GIT")),
        Err(DestinationError::InsideGitDir)
    );
    assert_eq!(
        check_destination(&root.path().join("repo").join(".Git").join("sub")),
        Err(DestinationError::InsideGitDir)
    );

    let file_parent = root.path().join("a-file");
    fs::write(&file_parent, "x").expect("write file");
    assert_eq!(
        check_destination(&file_parent.join("repo")),
        Err(DestinationError::ParentNotDirectory)
    );

    assert_eq!(
        check_destination(&file_parent.join("missing").join("repo")),
        Err(DestinationError::ParentNotCreatable)
    );
}

#[test]
fn check_destination_accepts_up_to_the_limit_of_new_parent_folders() {
    let root = tempfile::tempdir().expect("temp root");

    let two_new = root.path().join("work").join("team").join("repo");
    assert_eq!(check_destination(&two_new), Ok(DestinationState::Free));
    assert!(!root.path().join("work").exists(), "a check makes no folder");

    let mut at_limit = root.path().to_path_buf();
    for level in 0..MAX_NEW_PARENT_FOLDERS {
        at_limit.push(format!("level-{level}"));
    }
    assert_eq!(check_destination(&at_limit.join("repo")), Ok(DestinationState::Free));

    let over_limit = at_limit.join("one-more").join("repo");
    assert_eq!(
        check_destination(&over_limit),
        Err(DestinationError::ParentNotCreatable)
    );
}

#[cfg(unix)]
#[test]
fn check_destination_treats_symlink_and_symlinked_git_config_as_occupied() {
    use std::os::unix::fs::symlink;

    let root = tempfile::tempdir().expect("temp root");
    let target = root.path().join("real-empty");
    fs::create_dir(&target).expect("mkdir target");

    let link = root.path().join("link-dest");
    symlink(&target, &link).expect("symlink dest");
    assert_eq!(check_destination(&link), Ok(DestinationState::Occupied));

    let sneaky = root.path().join("sneaky-repo");
    fs::create_dir_all(sneaky.join(".git")).expect("mkdir .git");
    let real_cfg = root.path().join("real-cfg");
    fs::write(
        &real_cfg,
        "[remote \"origin\"]\n\turl = https://github.com/acme/parking-web.git\n",
    )
    .expect("write cfg");
    symlink(&real_cfg, sneaky.join(".git/config")).expect("symlink config");
    assert_eq!(check_destination(&sneaky), Ok(DestinationState::Occupied));
}
