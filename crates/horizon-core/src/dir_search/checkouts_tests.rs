use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use super::super::guard::{guarded_union, macos_guarded_below, resolved};
use super::{
    BoundHit, Checkout, CheckoutCache, CheckoutSearchCancel, CheckoutSearchEvent, CheckoutSearchResult, SEARCHES,
    SEARCHING, WalkLimits, checkout_outside, checkouts, checkouts_with_limits, read_checkout, spawn_checkout_search_in,
    walk_checkouts,
};
use crate::dir_search::RemoteName;

fn make_repo(root: &Path, rel: &str, head: &str, origin: Option<&str>) {
    let git = root.join(rel).join(".git");
    fs::create_dir_all(&git).unwrap();
    fs::write(git.join("HEAD"), head).unwrap();
    if let Some(url) = origin {
        fs::write(git.join("config"), format!("[remote \"origin\"]\n\turl = {url}\n")).unwrap();
    }
}

fn guard(folders: &[&Path]) -> Vec<PathBuf> {
    folders
        .iter()
        .flat_map(|folder| [folder.to_path_buf(), fs::canonicalize(folder).unwrap()])
        .collect()
}

#[test]
fn finds_checkouts_at_depths_one_through_four_and_not_five() {
    let home = tempfile::tempdir().unwrap();
    make_repo(home.path(), "d1", "ref: refs/heads/main\n", None);
    make_repo(home.path(), "a/d2", "ref: refs/heads/main\n", None);
    make_repo(home.path(), "a/b/d3", "ref: refs/heads/main\n", None);
    make_repo(home.path(), "a/b/c/d4", "ref: refs/heads/main\n", None);
    make_repo(home.path(), "a/b/c/d/d5", "ref: refs/heads/main\n", None);

    let result = checkouts(home.path());
    assert_eq!(result.bound_hit, None);
    let names: Vec<&str> = result.checkouts.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["d1", "d2", "d3", "d4"]);
}

#[test]
fn skips_hidden_skip_names_and_nested_checkouts() {
    let home = tempfile::tempdir().unwrap();
    make_repo(
        home.path(),
        "github/acme/web",
        "ref: refs/heads/main\n",
        Some("https://github.com/acme/web.git"),
    );
    make_repo(home.path(), "github/acme/web/nested/inner", "ref: refs/heads/x\n", None);
    make_repo(home.path(), ".hidden/secret", "ref: refs/heads/main\n", None);
    make_repo(home.path(), "code/node_modules/pkg", "ref: refs/heads/main\n", None);
    make_repo(home.path(), "code/vendor", "ref: refs/heads/main\n", None);

    let result = checkouts(home.path());
    assert_eq!(result.bound_hit, None);
    let names: Vec<&str> = result.checkouts.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["vendor", "web"]);

    let web = result.checkouts.iter().find(|c| c.name == "web").unwrap();
    assert_eq!(web.branch.as_deref(), Some("main"));
    assert_eq!(
        web.remote,
        Some(RemoteName {
            host: "github.com".to_string(),
            owner: "acme".to_string(),
            repo: "web".to_string(),
        })
    );
}

#[cfg(unix)]
#[test]
fn symlink_loop_ends_and_linked_checkout_counts_once() {
    let home = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    make_repo(
        elsewhere.path(),
        "acme/web",
        "ref: refs/heads/main\n",
        Some("git@github.com:acme/web.git"),
    );
    std::os::unix::fs::symlink(elsewhere.path(), home.path().join("github")).unwrap();
    std::os::unix::fs::symlink(elsewhere.path(), home.path().join("code")).unwrap();
    std::os::unix::fs::symlink(home.path(), home.path().join("loop")).unwrap();

    let result = checkouts(home.path());
    assert_eq!(result.bound_hit, None);
    assert_eq!(result.checkouts.len(), 1, "{:?}", result.checkouts);
    assert_eq!(result.checkouts[0].name, "web");
}

#[test]
fn entry_bound_stops_walk_and_reports_visits() {
    let home = tempfile::tempdir().unwrap();
    for idx in 0..25 {
        make_repo(home.path(), &format!("repo-{idx:02}"), "ref: refs/heads/main\n", None);
    }

    let cancel = CheckoutSearchCancel::new();
    let limits = WalkLimits {
        max_depth: 4,
        max_checkouts: 100,
        max_visits: 10,
    };
    let result = checkouts_with_limits(home.path(), limits, &cancel);
    assert_eq!(result.bound_hit, Some(BoundHit::Visits));
    assert!(result.checkouts.len() < 25);
}

#[test]
fn checkout_bound_stops_walk_and_reports_checkouts() {
    let home = tempfile::tempdir().unwrap();
    for idx in 0..10 {
        make_repo(home.path(), &format!("repo-{idx:02}"), "ref: refs/heads/main\n", None);
    }

    let cancel = CheckoutSearchCancel::new();
    let limits = WalkLimits {
        max_depth: 4,
        max_checkouts: 3,
        max_visits: 1_000,
    };
    let result = checkouts_with_limits(home.path(), limits, &cancel);
    assert_eq!(result.bound_hit, Some(BoundHit::Checkouts));
    assert_eq!(result.checkouts.len(), 3);
}

#[test]
fn cancel_flag_stops_walk_early() {
    let home = tempfile::tempdir().unwrap();
    for idx in 0..20 {
        make_repo(home.path(), &format!("repo-{idx:02}"), "ref: refs/heads/main\n", None);
    }

    let cancel = CheckoutSearchCancel::new();
    let mut seen = 0;
    let result = walk_checkouts(home.path(), &[], WalkLimits::default(), &cancel, &mut |_| {
        seen += 1;
        if seen >= 3 {
            cancel.cancel();
        }
        true
    });
    assert_eq!(result.bound_hit, None);
    assert_eq!(result.checkouts.len(), 3);
}

#[test]
fn dropping_search_handle_cancels_background_walk() {
    let home = tempfile::tempdir().unwrap();
    for idx in 0..5 {
        make_repo(home.path(), &format!("repo-{idx:02}"), "ref: refs/heads/main\n", None);
    }

    let search = spawn_checkout_search_in(home.path().to_path_buf()).expect("search starts");
    let cancel = search.cancel_handle();
    assert!(!cancel.is_cancelled());
    drop(search);
    assert!(cancel.is_cancelled());
}

#[test]
fn reads_worktree_git_file_and_commondir_config() {
    let home = tempfile::tempdir().unwrap();
    let main = home.path().join("code/web/.git");
    let own = main.join("worktrees/fix");
    fs::create_dir_all(&own).unwrap();
    fs::write(own.join("HEAD"), "ref: refs/heads/fix\n").unwrap();
    fs::write(own.join("commondir"), "../..\n").unwrap();
    fs::write(
        main.join("config"),
        "[remote \"origin\"]\n\turl = https://user:secret@github.com/acme/web.git\n",
    )
    .unwrap();

    let tree = home.path().join("trees/fix");
    fs::create_dir_all(&tree).unwrap();
    fs::write(tree.join(".git"), format!("gitdir: {}\n", own.display())).unwrap();

    let checkout = read_checkout(&tree, &[]).expect("worktree checkout");
    assert_eq!(checkout.name, "fix");
    assert_eq!(checkout.branch.as_deref(), Some("fix"));
    assert_eq!(
        checkout.remote,
        Some(RemoteName {
            host: "github.com".to_string(),
            owner: "acme".to_string(),
            repo: "web".to_string(),
        })
    );
}

#[test]
fn reads_branch_detached_reftable_and_oversized_head() {
    let home = tempfile::tempdir().unwrap();

    make_repo(home.path(), "branch-repo", "ref: refs/heads/feat/index\n", None);
    let branch_checkout = read_checkout(&home.path().join("branch-repo"), &[]).unwrap();
    assert_eq!(branch_checkout.branch.as_deref(), Some("feat/index"));

    make_repo(
        home.path(),
        "detached-repo",
        "0123456789abcdef0123456789abcdef01234567\n",
        None,
    );
    let detached = read_checkout(&home.path().join("detached-repo"), &[]).unwrap();
    assert_eq!(detached.branch, None);

    make_repo(home.path(), "reftable-repo", "ref: refs/heads/.invalid\n", None);
    let reftable = read_checkout(&home.path().join("reftable-repo"), &[]).unwrap();
    assert_eq!(reftable.branch, None);

    let oversized = home.path().join("oversized-repo");
    fs::create_dir_all(oversized.join(".git")).unwrap();
    let mut big_head = String::from("ref: refs/heads/");
    big_head.push_str(&"a".repeat(256 * 1024 + 10));
    fs::write(oversized.join(".git/HEAD"), big_head).unwrap();
    let oversized_checkout = read_checkout(&oversized, &[]).unwrap();
    assert_eq!(oversized_checkout.branch, None);
}

#[cfg(unix)]
#[test]
fn refuses_pipe_for_dot_git_and_head_without_hanging() {
    let home = tempfile::tempdir().unwrap();

    let git_pipe_repo = home.path().join("git-pipe");
    fs::create_dir_all(&git_pipe_repo).unwrap();
    let made_git = std::process::Command::new("mkfifo")
        .arg(git_pipe_repo.join(".git"))
        .status();
    if !made_git.is_ok_and(|status| status.success()) {
        return;
    }
    assert_eq!(read_checkout(&git_pipe_repo, &[]), None);

    let head_pipe_repo = home.path().join("head-pipe");
    fs::create_dir_all(head_pipe_repo.join(".git")).unwrap();
    let made_head = std::process::Command::new("mkfifo")
        .arg(head_pipe_repo.join(".git/HEAD"))
        .status();
    if !made_head.is_ok_and(|status| status.success()) {
        return;
    }
    let checkout = read_checkout(&head_pipe_repo, &[]).expect("repo folder still recognized");
    assert_eq!(checkout.branch, None);
}

#[test]
fn macos_guarded_folders_are_skipped_in_walk_and_checkout_read() {
    let home = tempfile::tempdir().unwrap();
    let documents = home.path().join("Documents");
    make_repo(home.path(), "Documents/secret-repo", "ref: refs/heads/main\n", None);
    make_repo(home.path(), "code/public-repo", "ref: refs/heads/main\n", None);

    let guarded = macos_guarded_below(home.path());
    let cancel = CheckoutSearchCancel::new();
    let result = walk_checkouts(home.path(), &guarded, WalkLimits::default(), &cancel, &mut |_| true);
    let names: Vec<&str> = result.checkouts.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["public-repo"]);

    fs::create_dir_all(documents.join(".git")).unwrap();
    assert_eq!(checkout_outside(&documents, &guarded), None);
    assert_eq!(checkout_outside(&home.path().join("documents"), &guarded), None);
}

#[cfg(unix)]
#[test]
fn search_below_the_home_folder_still_guards_the_home_folders() {
    let home = tempfile::tempdir().unwrap();
    make_repo(home.path(), "Documents/secret-repo", "ref: refs/heads/main\n", None);
    make_repo(home.path(), "github/public-repo", "ref: refs/heads/main\n", None);
    let root = home.path().join("github");
    std::os::unix::fs::symlink(home.path().join("Documents"), root.join("docs-link")).unwrap();

    let guarded = guarded_union(&root, Some(home.path()));
    assert!(guarded.contains(&home.path().join("Documents")));
    assert!(guarded.contains(&root.join("Documents")));

    let cancel = CheckoutSearchCancel::new();
    let result = walk_checkouts(&root, &guarded, WalkLimits::default(), &cancel, &mut |_| true);
    let names: Vec<&str> = result.checkouts.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["public-repo"]);

    // Without the home folder in the guard, the link leads the walk into the guarded folder.
    let root_only = macos_guarded_below(&root);
    let unguarded = walk_checkouts(&root, &root_only, WalkLimits::default(), &cancel, &mut |_| true);
    assert_eq!(unguarded.checkouts.len(), 2);
}

#[cfg(unix)]
#[test]
fn link_into_guarded_folder_is_refused_and_worktree_in_guarded_folder_is_unread() {
    let home = tempfile::tempdir().unwrap();
    let documents = home.path().join("Documents");
    let project = documents.join("project");
    make_repo(home.path(), "Documents/project", "ref: refs/heads/main\n", None);
    let alias = home.path().join("alias");
    std::os::unix::fs::symlink(&project, &alias).unwrap();

    let guarded = guard(&[&documents]);
    assert_eq!(checkout_outside(&alias, &guarded), None);
    let typed = checkout_outside(&project, &guarded).expect("typed inside guarded folder");
    assert_eq!(typed.remote, None);
    assert_eq!(typed.branch, None);

    assert_eq!(resolved(&alias.join("../project"), &guarded), None);

    let worktree = home.path().join("code/web");
    fs::create_dir_all(&worktree).unwrap();
    let gitdir = home.path().join("Documents/main/.git/worktrees/web");
    fs::create_dir_all(&gitdir).unwrap();
    fs::write(gitdir.join("HEAD"), "ref: refs/heads/fix\n").unwrap();
    fs::write(worktree.join(".git"), format!("gitdir: {}\n", gitdir.display())).unwrap();
    let checkout = read_checkout(&worktree, &guarded).expect("listed without reading");
    assert_eq!(checkout.branch, None);
    assert_eq!(checkout.remote, None);
}

#[test]
fn background_search_streams_batches_and_finishes_with_done() {
    let home = tempfile::tempdir().unwrap();
    for idx in 0..40 {
        make_repo(
            home.path(),
            &format!("code/repo-{idx:02}"),
            "ref: refs/heads/main\n",
            None,
        );
    }

    let search = spawn_checkout_search_in(home.path().to_path_buf()).expect("search starts");
    let mut saw_batch = false;
    let mut done_result = None;
    while let Ok(event) = search.recv_timeout(Duration::from_secs(5)) {
        match event {
            CheckoutSearchEvent::Batch(batch) => {
                if !batch.is_empty() {
                    saw_batch = true;
                }
            }
            CheckoutSearchEvent::Done(result) => {
                done_result = Some(result);
                break;
            }
        }
    }
    assert!(saw_batch, "expected at least one incremental batch");
    let result = done_result.expect("expected Done event");
    assert_eq!(result.bound_hit, None);
    assert_eq!(result.checkouts.len(), 40);
}

#[test]
fn concurrency_cap_rejects_third_simultaneous_search() {
    let home = tempfile::tempdir().unwrap();
    SEARCHING.fetch_add(SEARCHES, Ordering::AcqRel);
    let search = spawn_checkout_search_in(home.path().to_path_buf());
    SEARCHING.fetch_sub(SEARCHES, Ordering::AcqRel);
    assert!(search.is_none());
}

#[test]
fn cache_tracks_last_result_and_age() {
    let mut cache = CheckoutCache::new();
    let t0 = Instant::now();
    assert!(cache.checkouts().is_empty());
    assert_eq!(cache.age_at(t0), None);
    assert!(cache.is_stale_at(Duration::from_secs(30), t0));

    let sample = CheckoutSearchResult {
        checkouts: vec![Checkout {
            path: PathBuf::from("/home/dev/code/web"),
            name: "web".to_string(),
            remote: None,
            branch: Some("main".to_string()),
        }],
        bound_hit: None,
    };
    cache.update_at(sample.clone(), t0);
    assert_eq!(cache.checkouts().len(), 1);
    assert_eq!(cache.result(), Some(&sample));
    assert_eq!(cache.age_at(t0 + Duration::from_secs(5)), Some(Duration::from_secs(5)));
    assert!(!cache.is_stale_at(Duration::from_secs(30), t0 + Duration::from_secs(5)));
    assert!(cache.is_stale_at(Duration::from_secs(30), t0 + Duration::from_secs(30)));

    cache.clear();
    assert!(cache.checkouts().is_empty());
    assert_eq!(cache.result(), None);
}
