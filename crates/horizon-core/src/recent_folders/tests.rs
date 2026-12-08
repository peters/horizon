use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tempfile::TempDir;

use crate::board::{Board, MAX_PENDING_RECENT_FOLDER_EVENTS, RecentFolderEvent};
use crate::dir_search::{Checkout, RemoteName};
use crate::horizon_home::HorizonHome;

use super::git_head::MAX_GIT_HEAD_BYTES;
use super::sections::{
    FolderCandidate, MAX_CHECKOUT_ROWS, MAX_RECENT_EMPTY_QUERY, PickerRow, build_workspace_picker_sections,
    build_workspace_picker_sections_for_home, format_checkout_meta, format_recent_meta, format_relative_time,
    is_workspace_path_query,
};
use super::{
    MAX_RECENT_FOLDERS, MAX_RECENT_FOLDERS_BYTES, RecentFolder, RecentFolderSnapshot, RecentFoldersError,
    RecentFoldersStore, RecentFoldersWorker, read_git_branch, recent_folders_path_for,
};

#[test]
fn store_records_dedupes_orders_and_caps_at_50() {
    let temp = TempDir::new().expect("temp dir");
    let mut store = RecentFoldersStore::default();

    for index in 0..55_u64 {
        let dir = temp.path().join(format!("repo-{index:02}"));
        fs::create_dir_all(&dir).expect("create dir");
        store.record(dir, &format!("repo-{index:02}"), 1_000 + index);
    }

    assert_eq!(store.entries().len(), MAX_RECENT_FOLDERS);
    assert_eq!(store.entries()[0].name, "repo-54");
    assert_eq!(store.entries()[MAX_RECENT_FOLDERS - 1].name, "repo-05");

    // Recording an existing folder with a trailing separator dedupes and moves it to the top.
    let reused = temp.path().join("repo-10");
    let with_slash = PathBuf::from(format!("{}/", reused.display()));
    store.record(with_slash, "repo-10", 2_000);
    assert_eq!(store.entries().len(), MAX_RECENT_FOLDERS);
    assert_eq!(store.entries()[0].name, "repo-10");
    assert_eq!(store.entries()[0].last_used_secs, 2_000);
}

#[cfg(unix)]
#[test]
fn store_dedupes_symlinks_and_handles_broken_symlink_without_panic() {
    let temp = TempDir::new().expect("temp dir");
    let real_dir = temp.path().join("real-repo");
    fs::create_dir_all(&real_dir).expect("real dir");
    let link_dir = temp.path().join("link-repo");
    std::os::unix::fs::symlink(&real_dir, &link_dir).expect("symlink");

    let mut store = RecentFoldersStore::default();
    store.record(real_dir, "real-repo", 100);
    store.record(link_dir, "link-repo", 200);
    assert_eq!(store.entries().len(), 1);
    assert_eq!(store.entries()[0].last_used_secs, 200);

    // Broken symlink cannot be canonicalized; lexical identity still dedupes it.
    let broken = temp.path().join("broken-link");
    std::os::unix::fs::symlink(temp.path().join("does-not-exist"), &broken).expect("broken symlink");
    store.record(broken.clone(), "broken-link", 300);
    store.record(broken, "broken-link", 400);
    assert_eq!(store.entries().len(), 2);
    assert_eq!(store.entries()[0].last_used_secs, 400);
}

#[test]
fn store_refresh_updates_existing_and_records_untracked_workspace_dir() {
    let temp = TempDir::new().expect("temp dir");
    let first = temp.path().join("first");
    let second = temp.path().join("second");
    fs::create_dir_all(&first).expect("first");
    fs::create_dir_all(&second).expect("second");

    let mut store = RecentFoldersStore::default();
    store.record(first.clone(), "custom-first", 100);
    store.record(second.clone(), "second", 200);

    store.refresh(first, 300);
    assert_eq!(store.entries()[0].name, "custom-first");
    assert_eq!(store.entries()[0].last_used_secs, 300);

    let third = temp.path().join("third");
    fs::create_dir_all(&third).expect("third");
    store.refresh(third, 400);
    assert_eq!(store.entries()[0].name, "third");
    assert_eq!(store.entries()[0].last_used_secs, 400);
}

#[test]
fn store_persistence_round_trip_and_missing_corrupt_oversized_files() {
    let temp = TempDir::new().expect("temp dir");
    let file = temp.path().join("recent-folders.json");

    // Missing file yields empty store.
    assert!(RecentFoldersStore::load_from_path(&file).entries().is_empty());

    let repo = temp.path().join("parking-web");
    fs::create_dir_all(&repo).expect("repo");
    let mut store = RecentFoldersStore::default();
    store.record(repo.clone(), "parking-web", 1_700_000_000);
    store.save_to_path(&file).expect("save");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(&file).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "recent-folders.json must be owner-only");
    }

    let loaded = RecentFoldersStore::load_from_path(&file);
    assert_eq!(loaded.entries().len(), 1);
    assert_eq!(loaded.entries()[0].path, repo);
    assert_eq!(loaded.entries()[0].name, "parking-web");
    assert_eq!(loaded.entries()[0].last_used_secs, 1_700_000_000);

    // Corrupt JSON yields empty store without panicking.
    fs::write(&file, b"{not valid json").expect("corrupt");
    assert!(matches!(
        RecentFoldersStore::try_load_from_path(&file),
        Err(RecentFoldersError::Json(_))
    ));
    assert!(RecentFoldersStore::load_from_path(&file).entries().is_empty());

    // Oversized file (> 256 KiB) is rejected and yields empty store.
    let huge = vec![b' '; usize::try_from(MAX_RECENT_FOLDERS_BYTES + 16).expect("size fits")];
    fs::write(&file, &huge).expect("huge");
    assert!(matches!(
        RecentFoldersStore::try_load_from_path(&file),
        Err(RecentFoldersError::TooLarge { .. })
    ));
    assert!(RecentFoldersStore::load_from_path(&file).entries().is_empty());
}

#[test]
fn snapshot_omits_deleted_folders_without_removing_them_from_store() {
    let temp = TempDir::new().expect("temp dir");
    let kept = temp.path().join("kept");
    let gone = temp.path().join("gone");
    fs::create_dir_all(&kept).expect("kept");
    fs::create_dir_all(&gone).expect("gone");

    let mut store = RecentFoldersStore::default();
    store.record(kept.clone(), "kept", 100);
    store.record(gone.clone(), "gone", 200);
    fs::remove_dir_all(&gone).expect("remove gone");

    let snapshot = store.snapshot_existing();
    assert_eq!(snapshot.len(), 1);
    assert_eq!(snapshot[0].entry.path, kept);
    // The deleted folder stays in the store until pushed out by the 50-entry cap.
    assert_eq!(store.entries().len(), 2);
}

#[test]
fn ephemeral_worker_writes_nothing_to_disk() {
    let temp = TempDir::new().expect("temp dir");
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("repo");

    let mut worker = RecentFoldersWorker::ephemeral();
    worker.record(repo.clone(), "repo".to_string(), 500);
    assert!(worker.flush(Duration::from_secs(5)));

    let rx = worker.request_snapshot(None);
    let snapshot = rx.recv_timeout(Duration::from_secs(5)).expect("snapshot");
    assert_eq!(snapshot.len(), 1);
    assert_eq!(snapshot[0].entry.path, repo);

    // No recent-folders.json was created anywhere under temp.
    assert!(!temp.path().join("recent-folders.json").exists());
}

#[test]
fn recent_folders_path_respects_horizon_home_and_custom_config() {
    let home = HorizonHome::from_root(PathBuf::from("/tmp/horizon-home"));
    assert_eq!(
        recent_folders_path_for(&home, &home.config_path()),
        PathBuf::from("/tmp/horizon-home/recent-folders.json")
    );
    assert_eq!(
        recent_folders_path_for(&home, Path::new("/tmp/custom-run/config.yaml")),
        PathBuf::from("/tmp/custom-run/recent-folders.json")
    );
}

#[test]
fn git_branch_reader_handles_branch_detached_and_worktree_gitdir() {
    let temp = TempDir::new().expect("temp dir");

    // Normal branch.
    let normal = temp.path().join("normal");
    fs::create_dir_all(normal.join(".git")).expect("git dir");
    fs::write(normal.join(".git/HEAD"), "ref: refs/heads/fix/invoice-dates\n").expect("head");
    assert_eq!(read_git_branch(&normal).as_deref(), Some("fix/invoice-dates"));

    // Detached HEAD (SHA-1).
    let detached = temp.path().join("detached");
    fs::create_dir_all(detached.join(".git")).expect("git dir");
    fs::write(detached.join(".git/HEAD"), "0123456789abcdef0123456789abcdef01234567\n").expect("detached head");
    assert_eq!(read_git_branch(&detached).as_deref(), Some("0123456"));

    // Worktree .git file pointing to a relative gitdir.
    let real_gitdir = temp.path().join("bare-gitdir");
    fs::create_dir_all(&real_gitdir).expect("real gitdir");
    fs::write(real_gitdir.join("HEAD"), "ref: refs/heads/main\n").expect("worktree head");
    let worktree = temp.path().join("worktree");
    fs::create_dir_all(&worktree).expect("worktree");
    fs::write(worktree.join(".git"), "gitdir: ../bare-gitdir\n").expect("git file");
    assert_eq!(read_git_branch(&worktree).as_deref(), Some("main"));

    // Oversized HEAD is refused.
    let oversized = temp.path().join("oversized");
    fs::create_dir_all(oversized.join(".git")).expect("git dir");
    let big = format!(
        "ref: refs/heads/main\n{}",
        "x".repeat(usize::try_from(MAX_GIT_HEAD_BYTES + 32).expect("size fits"))
    );
    fs::write(oversized.join(".git/HEAD"), big).expect("big head");
    assert_eq!(read_git_branch(&oversized), None);
}

#[cfg(unix)]
#[test]
fn git_branch_reader_refuses_symlinks_and_named_pipes() {
    let temp = TempDir::new().expect("temp dir");

    // Symlink HEAD is refused.
    let symlink_head = temp.path().join("symlink-head");
    fs::create_dir_all(symlink_head.join(".git")).expect("git dir");
    let target = temp.path().join("real-head");
    fs::write(&target, "ref: refs/heads/main\n").expect("target");
    std::os::unix::fs::symlink(&target, symlink_head.join(".git/HEAD")).expect("symlink");
    assert_eq!(read_git_branch(&symlink_head), None);

    // Symlink .git directory is refused.
    let symlink_dot_git = temp.path().join("symlink-dot-git");
    fs::create_dir_all(&symlink_dot_git).expect("folder");
    let real_git = temp.path().join("real-git");
    fs::create_dir_all(&real_git).expect("real git");
    fs::write(real_git.join("HEAD"), "ref: refs/heads/main\n").expect("head");
    std::os::unix::fs::symlink(&real_git, symlink_dot_git.join(".git")).expect("symlink");
    assert_eq!(read_git_branch(&symlink_dot_git), None);

    // Named pipe (FIFO) HEAD is refused without blocking.
    let fifo_repo = temp.path().join("fifo-repo");
    fs::create_dir_all(fifo_repo.join(".git")).expect("git dir");
    let fifo_path = fifo_repo.join(".git/HEAD");
    let made = std::process::Command::new("mkfifo")
        .arg(&fifo_path)
        .status()
        .expect("run mkfifo");
    assert!(made.success(), "mkfifo failed");
    assert_eq!(read_git_branch(&fifo_repo), None);
}

#[test]
fn board_recent_folder_event_queue_is_bounded_and_merges_duplicates() {
    let mut board = Board::new();
    let ws = board.create_workspace("main");

    // Push more distinct folders than the queue cap without draining.
    let total = MAX_PENDING_RECENT_FOLDER_EVENTS + 10;
    for index in 0..total {
        let dir = PathBuf::from(format!("/work/repo-{index:03}"));
        assert!(board.set_workspace_directory(ws, Some(&dir)));
    }

    let drained = board.take_recent_folder_events();
    assert_eq!(drained.len(), MAX_PENDING_RECENT_FOLDER_EVENTS);
    // Oldest 10 entries were dropped; entry 10 is now first and last is total - 1.
    assert_eq!(drained[0], RecentFolderEvent::Used(PathBuf::from("/work/repo-010")));
    assert_eq!(
        drained[MAX_PENDING_RECENT_FOLDER_EVENTS - 1],
        RecentFolderEvent::Used(PathBuf::from(format!("/work/repo-{:03}", total - 1)))
    );
    assert!(board.take_recent_folder_events().is_empty());

    // Repeated events for the same folder coalesce into the latest event at the back.
    let ws_a = board.create_workspace("a");
    let ws_b = board.create_workspace("b");
    let dir_a = PathBuf::from("/work/alpha");
    let dir_b = PathBuf::from("/work/beta");
    assert!(board.set_workspace_directory(ws_a, Some(&dir_a)));
    assert!(board.set_workspace_directory(ws_b, Some(&dir_b)));
    board.remove_workspace(ws_a);

    let merged = board.take_recent_folder_events();
    assert_eq!(
        merged,
        vec![RecentFolderEvent::Used(dir_b), RecentFolderEvent::Closed(dir_a)]
    );
}

#[test]
fn sections_cover_empty_name_path_dedupe_and_open_now() {
    let now = 10_000_000_u64;
    let mut recents = Vec::new();
    for index in 0..10_u64 {
        recents.push(RecentFolderSnapshot {
            entry: RecentFolder {
                path: PathBuf::from(format!("/work/repo-{index}")),
                name: format!("repo-{index}"),
                last_used_secs: now - index * 3_600,
            },
            branch: (index == 0).then(|| "main".to_string()),
        });
    }
    let folders = vec![
        FolderCandidate {
            path: PathBuf::from("/work/repo-0"),
            is_project: true,
        },
        FolderCandidate {
            path: PathBuf::from("/work/extra-dir"),
            is_project: false,
        },
    ];
    let open = vec![PathBuf::from("/work/repo-0")];

    // Empty query: RECENT capped at 8, FOLDERS deduped against shown recents.
    let empty_sections = build_workspace_picker_sections("", &recents, &[], &folders, &open, now);
    assert_eq!(empty_sections.len(), 2);
    assert_eq!(empty_sections[0].label, Some("RECENT"));
    assert_eq!(empty_sections[0].rows.len(), MAX_RECENT_EMPTY_QUERY);
    assert_eq!(empty_sections[1].label, Some("FOLDERS"));
    assert_eq!(empty_sections[1].rows.len(), 1);
    assert_eq!(empty_sections[1].rows[0].path(), Path::new("/work/extra-dir"));

    match &empty_sections[0].rows[0] {
        PickerRow::Recent { meta, is_open, .. } => {
            assert!(*is_open);
            assert_eq!(meta, "main · open now");
        }
        PickerRow::Checkout { .. } | PickerRow::Folder { .. } => panic!("expected recent row"),
    }

    // Name query: matches all words across name/path and dedupes FOLDERS.
    let name_sections = build_workspace_picker_sections("work repo-0", &recents, &[], &folders, &open, now);
    assert_eq!(name_sections.len(), 2);
    assert_eq!(name_sections[0].label, Some("RECENT"));
    assert_eq!(name_sections[0].rows.len(), 1);
    assert_eq!(name_sections[0].rows[0].path(), Path::new("/work/repo-0"));
    assert_eq!(name_sections[1].label, Some("FOLDERS"));
    assert_eq!(name_sections[1].rows.len(), 1);
    assert_eq!(name_sections[1].rows[0].path(), Path::new("/work/extra-dir"));

    // Path query: single untitled section with folder results only.
    let path_sections = build_workspace_picker_sections("/work/", &recents, &[], &folders, &open, now);
    assert_eq!(path_sections.len(), 1);
    assert_eq!(path_sections[0].label, None);
    assert_eq!(path_sections[0].rows.len(), 2);
}

fn sample_checkout(path: &str, name: &str, remote: Option<(&str, &str)>, branch: Option<&str>) -> Checkout {
    Checkout {
        path: PathBuf::from(path),
        name: name.to_string(),
        remote: remote.map(|(owner, repo)| RemoteName {
            host: "github.com".to_string(),
            owner: owner.to_string(),
            repo: repo.to_string(),
        }),
        branch: branch.map(str::to_string),
    }
}

#[test]
fn sections_place_on_this_computer_between_recent_and_folders_with_cap_and_dedup() {
    let home = Path::new("/home/dev");
    let now = 10_000_000_u64;
    let recents = vec![RecentFolderSnapshot {
        entry: RecentFolder {
            path: PathBuf::from("/home/dev/code/park-recent"),
            name: "park-recent".to_string(),
            last_used_secs: now - 120,
        },
        branch: Some("main".to_string()),
    }];

    // 10 matching checkouts, plus one duplicate of the RECENT entry (with trailing slash).
    let mut checkouts = vec![sample_checkout(
        "/home/dev/code/park-recent/",
        "park-recent",
        Some(("acme", "park-recent")),
        Some("main"),
    )];
    for index in 0..10_usize {
        checkouts.push(sample_checkout(
            &format!("/home/dev/code/park-{index:02}"),
            &format!("park-{index:02}"),
            Some(("acme", &format!("parking-{index:02}"))),
            Some("main"),
        ));
    }

    let folders = vec![
        FolderCandidate {
            path: PathBuf::from("/home/dev/code/park-recent"),
            is_project: true,
        },
        FolderCandidate {
            path: PathBuf::from("/home/dev/code/park-00"),
            is_project: true,
        },
        FolderCandidate {
            path: PathBuf::from("/home/dev/docs/park-notes"),
            is_project: false,
        },
    ];

    // Empty field hides ON THIS COMPUTER even when checkouts exist.
    let empty = build_workspace_picker_sections_for_home("", &recents, &checkouts, &folders, &[], Some(home), now);
    let empty_labels: Vec<Option<&str>> = empty.iter().map(|s| s.label).collect();
    assert_eq!(empty_labels, vec![Some("RECENT"), Some("FOLDERS")]);

    // Bare-name query: RECENT -> ON THIS COMPUTER (capped at 8, deduped against RECENT) -> FOLDERS (deduped against both).
    let sections =
        build_workspace_picker_sections_for_home("park", &recents, &checkouts, &folders, &[], Some(home), now);
    let labels: Vec<Option<&str>> = sections.iter().map(|s| s.label).collect();
    assert_eq!(labels, vec![Some("RECENT"), Some("ON THIS COMPUTER"), Some("FOLDERS")]);
    assert_eq!(sections[0].rows.len(), 1);
    assert_eq!(sections[0].rows[0].path(), Path::new("/home/dev/code/park-recent"));
    assert_eq!(sections[1].rows.len(), MAX_CHECKOUT_ROWS);
    assert!(
        sections[1]
            .rows
            .iter()
            .all(|row| row.path() != Path::new("/home/dev/code/park-recent/")),
        "RECENT folder must not be repeated in ON THIS COMPUTER"
    );
    assert_eq!(sections[2].rows.len(), 1);
    assert_eq!(sections[2].rows[0].path(), Path::new("/home/dev/docs/park-notes"));

    match &sections[1].rows[0] {
        PickerRow::Checkout {
            name,
            display_path,
            meta,
            ..
        } => {
            assert_eq!(name, "park-00");
            assert_eq!(display_path, "~/code/park-00");
            assert_eq!(meta, "acme/parking-00 · main");
        }
        PickerRow::Recent { .. } | PickerRow::Folder { .. } => panic!("expected checkout row"),
    }
}

#[test]
fn owner_repo_query_rule_distinguishes_remote_matches_from_paths() {
    let home = Path::new("/home/dev");
    let now = 10_000_000_u64;
    let checkouts = vec![sample_checkout(
        "/home/dev/code/clients/pw-site",
        "pw-site",
        Some(("acme", "parking-web")),
        Some("main"),
    )];
    let folders = vec![FolderCandidate {
        path: PathBuf::from("/home/dev/github/some-folder"),
        is_project: false,
    }];

    // Matching owner/repo query is treated as a name query and finds the checkout.
    assert!(!is_workspace_path_query("acme/park", &checkouts, Some(home)));
    let matched =
        build_workspace_picker_sections_for_home("acme/park", &[], &checkouts, &folders, &[], Some(home), now);
    assert_eq!(matched[0].label, Some("ON THIS COMPUTER"));
    assert_eq!(matched[0].rows.len(), 1);
    assert_eq!(matched[0].rows[0].path(), Path::new("/home/dev/code/clients/pw-site"));

    // Non-matching owner/repo query falls back to unlabeled path completion.
    assert!(is_workspace_path_query("acme/missing", &checkouts, Some(home)));
    let no_match =
        build_workspace_picker_sections_for_home("acme/missing", &[], &checkouts, &folders, &[], Some(home), now);
    assert_eq!(no_match.len(), 1);
    assert_eq!(no_match[0].label, None);

    // A match in the path of a checkout, and not in its remote, stays a path query: the typed
    // folder `work/billing` is not replaced by the checkout `~/work/billing-service`.
    let by_path = vec![
        sample_checkout(
            "/home/dev/work/billing-service",
            "billing-service",
            Some(("acme", "invoices")),
            Some("main"),
        ),
        sample_checkout("/home/dev/work/billing-tools", "billing-tools", None, None),
    ];
    assert!(is_workspace_path_query("work/billing", &by_path, Some(home)));
    let typed = build_workspace_picker_sections_for_home("work/billing", &[], &by_path, &folders, &[], Some(home), now);
    assert_eq!(typed.len(), 1);
    assert_eq!(typed[0].label, None);
    // The remote of the same checkout still makes a name query, in any letter case.
    assert!(!is_workspace_path_query("Acme/Inv", &by_path, Some(home)));

    // Trailing slash (e.g. `github/`), leading `~`, `/`, `.`, or multiple slashes remain path queries.
    for path_query in ["github/", "~/acme/park", "/acme/park", "./acme/park", "a/b/c"] {
        assert!(
            is_workspace_path_query(path_query, &checkouts, Some(home)),
            "expected path query for {path_query:?}"
        );
        let sections =
            build_workspace_picker_sections_for_home(path_query, &[], &checkouts, &folders, &[], Some(home), now);
        assert_eq!(sections.len(), 1, "expected unlabeled section for {path_query:?}");
        assert_eq!(sections[0].label, None, "expected None label for {path_query:?}");
    }
}

#[test]
fn checkout_meta_formats_only_existing_parts() {
    let remote = RemoteName {
        host: "github.com".to_string(),
        owner: "acme".to_string(),
        repo: "parking-web".to_string(),
    };
    assert_eq!(
        format_checkout_meta(Some(&remote), Some("main")),
        "acme/parking-web · main"
    );
    assert_eq!(format_checkout_meta(Some(&remote), None), "acme/parking-web");
    assert_eq!(format_checkout_meta(None, Some("main")), "main");
    assert_eq!(format_checkout_meta(None, Some("   ")), "");
    assert_eq!(format_checkout_meta(None, None), "");
}

#[test]
fn relative_time_and_meta_cover_all_boundaries() {
    let now = 100_000_000_u64;
    assert_eq!(format_relative_time(now, now + 30), "just now");
    assert_eq!(format_relative_time(now, now), "just now");
    assert_eq!(format_relative_time(now, now - 59), "just now");
    assert_eq!(format_relative_time(now, now - 60), "1 min ago");
    assert_eq!(format_relative_time(now, now - 59 * 60), "59 min ago");
    assert_eq!(format_relative_time(now, now - 3_600), "1 h ago");
    assert_eq!(format_relative_time(now, now - 23 * 3_600), "23 h ago");
    assert_eq!(format_relative_time(now, now - 86_400), "1 d ago");
    assert_eq!(format_relative_time(now, now - 2 * 86_400), "2 d ago");
    assert_eq!(format_relative_time(now, now - 6 * 86_400), "6 d ago");
    assert_eq!(format_relative_time(now, now - 7 * 86_400), "1 week ago");
    assert_eq!(format_relative_time(now, now - 21 * 86_400), "3 weeks ago");
    assert_eq!(format_relative_time(now, now - 30 * 86_400), "1 month ago");
    assert_eq!(format_relative_time(now, now - 75 * 86_400), "2 months ago");

    assert_eq!(
        format_recent_meta(Some("main"), true, now - 500, now),
        "main · open now"
    );
    assert_eq!(format_recent_meta(None, true, now - 500, now), "open now");
    assert_eq!(
        format_recent_meta(Some("fix/invoice-dates"), false, now - 2 * 86_400, now),
        "fix/invoice-dates · 2 d ago"
    );
    assert_eq!(format_recent_meta(None, false, now - 21 * 86_400, now), "3 weeks ago");
}
