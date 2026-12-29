//! Shared `Hello` client version helper and in-process hub client lookup type.

use std::sync::Arc;

/// Read-only callback used by an in-process home publisher to attach the originating
/// session's sanitized `(client_software, client_version)` to home-side refusal logs.
pub type PanelFileClientLookup = Arc<dyn Fn(u64) -> Option<(String, String)> + Send + Sync>;

/// Short Git commit of this Horizon build when tracked at build time, or `None` when omitted.
#[must_use]
pub fn horizon_build_commit() -> Option<&'static str> {
    option_env!("HORIZON_GIT_SHORT_COMMIT")
        .map(str::trim)
        .filter(|commit| !commit.is_empty())
}

/// Workspace version plus the short Git commit (`<version>+<commit>`) when reliably tracked
/// at build time, or `<version>` only when omitted or unresolvable.
#[must_use]
pub fn horizon_client_version() -> String {
    format_client_version(env!("CARGO_PKG_VERSION"), horizon_build_commit())
}

/// Format a version string with an optional short commit suffix for `Hello.client_version`.
#[must_use]
pub fn format_client_version(pkg_version: &str, short_commit: Option<&str>) -> String {
    match short_commit.map(str::trim).filter(|s| !s.is_empty()) {
        Some(commit) => format!("{pkg_version}+{commit}"),
        None => pkg_version.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use horizon_sync_protocol::{CLIENT_INFO_INVALID, MAX_CLIENT_VERSION_BYTES, sanitize_client_info_for_log};

    use super::*;

    mod git_commit {
        include!("../../build/git_commit.rs");
    }

    const GIT_ENV_OVERRIDES: &[&str] = &[
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ];

    fn run_git(dir: &Path, args: &[&str]) -> String {
        let mut command = Command::new("git");
        command.current_dir(dir).args(args);
        for var in GIT_ENV_OVERRIDES {
            command.env_remove(var);
        }
        let output = command.output().expect("spawn git in test");
        assert!(
            output.status.success(),
            "git {:?} failed in {}: {}",
            args,
            dir.display(),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .expect("git stdout utf-8")
            .trim()
            .to_string()
    }

    fn git_commit_empty(repo: &Path, message: &str) -> String {
        run_git(
            repo,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--no-verify",
                "--allow-empty",
                "-qm",
                message,
            ],
        );
        run_git(repo, &["rev-parse", "--short=7", "HEAD"])
    }

    fn init_repo_with_commit(root: &Path, branch: &str) -> (PathBuf, String) {
        std::fs::create_dir_all(root.join("crates/horizon-core")).expect("create manifest dir");
        run_git(root, &["init", "-q", "-b", branch]);
        let commit = git_commit_empty(root, "initial commit");
        (root.join("crates/horizon-core"), commit)
    }

    fn canonical(path: &Path) -> PathBuf {
        std::fs::canonicalize(path).expect("canonicalize existing path")
    }

    #[test]
    fn format_client_version_appends_commit_only_when_present() {
        assert_eq!(format_client_version("0.2.7", Some("a1b2c3d")), "0.2.7+a1b2c3d");
        assert_eq!(format_client_version("0.2.7", None), "0.2.7");
        assert_eq!(format_client_version("0.2.7", Some("")), "0.2.7");
        assert_eq!(format_client_version("0.2.7", Some("   ")), "0.2.7");
    }

    #[test]
    fn horizon_client_version_passes_protocol_boundary_validation() {
        let ver = horizon_client_version();
        let expected = format_client_version(env!("CARGO_PKG_VERSION"), horizon_build_commit());
        assert_eq!(ver, expected);
        assert!(ver.starts_with(env!("CARGO_PKG_VERSION")));
        assert_eq!(sanitize_client_info_for_log(&ver, MAX_CLIENT_VERSION_BYTES), ver);
        assert_ne!(ver, CLIENT_INFO_INVALID);
    }

    #[test]
    fn build_commit_tracks_new_commits_in_repo_and_worktree() {
        let temp = tempfile::tempdir().expect("create temp dir");
        let main_repo = temp.path().join("main-repo");
        let (manifest_dir, c1) = init_repo_with_commit(&main_repo, "main");

        let info1 = git_commit::resolve_build_commit(Some(&manifest_dir), None);
        assert_eq!(info1.commit.as_deref(), Some(c1.as_str()));
        let v1 = format_client_version("0.2.7", info1.commit.as_deref());
        assert_eq!(v1, format!("0.2.7+{c1}"));
        assert_eq!(sanitize_client_info_for_log(&v1, MAX_CLIENT_VERSION_BYTES), v1);

        let main_git_dir = canonical(&main_repo.join(".git"));
        let main_head = main_git_dir.join("HEAD");
        let main_ref = main_git_dir.join("refs/heads/main");
        assert!(info1.rerun_paths.contains(&main_head));
        assert!(info1.rerun_paths.contains(&main_ref));
        assert!(info1.rerun_paths.iter().all(|path| path.exists()));

        // Make a second commit on main: the watched loose ref changes and the reported version updates.
        let ref_before = std::fs::read_to_string(&main_ref).expect("read main ref before c2");
        let c2 = git_commit_empty(&main_repo, "second commit");
        assert_ne!(c1, c2);
        let ref_after = std::fs::read_to_string(&main_ref).expect("read main ref after c2");
        assert_ne!(ref_before, ref_after, "watched ref file must change on commit");

        let info2 = git_commit::resolve_build_commit(Some(&manifest_dir), None);
        assert_eq!(info2.commit.as_deref(), Some(c2.as_str()));
        let v2 = format_client_version("0.2.7", info2.commit.as_deref());
        assert_eq!(v2, format!("0.2.7+{c2}"));
        assert_ne!(v1, v2);

        // Add a git worktree where `.git` is a file rather than a directory.
        let wt_dir = temp.path().join("wt-task");
        let wt_arg = wt_dir.to_str().expect("utf-8 worktree path");
        run_git(&main_repo, &["worktree", "add", "-q", "-b", "feat/wt-check", wt_arg]);
        assert!(wt_dir.join(".git").is_file(), "worktree .git must be a gitfile");
        let wt_manifest = wt_dir.join("crates/horizon-core");
        std::fs::create_dir_all(&wt_manifest).expect("create worktree manifest dir");

        let wt_info1 = git_commit::resolve_build_commit(Some(&wt_manifest), None);
        assert_eq!(wt_info1.commit.as_deref(), Some(c2.as_str()));
        let wt_git_dir = canonical(&PathBuf::from(run_git(&wt_dir, &["rev-parse", "--git-dir"])));
        let wt_head = wt_git_dir.join("HEAD");
        let wt_ref = main_git_dir.join("refs/heads/feat/wt-check");
        assert_ne!(wt_head, main_head, "worktree HEAD must live in the worktree git dir");
        assert!(wt_info1.rerun_paths.contains(&wt_head));
        assert!(wt_info1.rerun_paths.contains(&wt_ref));
        assert!(wt_info1.rerun_paths.iter().all(|path| path.exists()));

        // Commit inside the worktree: the watched common loose ref updates and version changes.
        let wt_ref_before = std::fs::read_to_string(&wt_ref).expect("read worktree ref before c3");
        let c3 = git_commit_empty(&wt_dir, "worktree commit");
        assert_ne!(c2, c3);
        let wt_ref_after = std::fs::read_to_string(&wt_ref).expect("read worktree ref after c3");
        assert_ne!(
            wt_ref_before, wt_ref_after,
            "watched worktree branch ref must change on commit"
        );

        let wt_info2 = git_commit::resolve_build_commit(Some(&wt_manifest), None);
        assert_eq!(wt_info2.commit.as_deref(), Some(c3.as_str()));
        assert_ne!(
            format_client_version("0.2.7", wt_info1.commit.as_deref()),
            format_client_version("0.2.7", wt_info2.commit.as_deref())
        );

        // Pack refs in the worktree: HEAD stays in the worktree git dir while packed-refs
        // and the watched refs/ ancestor live in the common git dir.
        run_git(&wt_dir, &["pack-refs", "--all"]);
        assert!(!wt_ref.exists(), "worktree branch loose ref must be packed");
        let common_packed_refs = main_git_dir.join("packed-refs");
        assert!(common_packed_refs.is_file());

        let wt_packed = git_commit::resolve_build_commit(Some(&wt_manifest), None);
        assert_eq!(wt_packed.commit.as_deref(), Some(c3.as_str()));
        assert!(wt_packed.rerun_paths.contains(&wt_head));
        assert!(wt_packed.rerun_paths.contains(&common_packed_refs));
        let wt_watched_dir = wt_packed
            .rerun_paths
            .iter()
            .find(|path| path.is_dir() && wt_ref.starts_with(path))
            .cloned()
            .expect("packed worktree ref must watch an existing ancestor dir under common refs/");
        assert!(wt_watched_dir.starts_with(main_git_dir.join("refs")));

        let c4 = git_commit_empty(&wt_dir, "worktree commit after pack-refs");
        assert_ne!(c3, c4);
        assert!(wt_ref.is_file());
        let wt_after_pack = git_commit::resolve_build_commit(Some(&wt_manifest), None);
        assert_eq!(wt_after_pack.commit.as_deref(), Some(c4.as_str()));
        assert!(wt_after_pack.rerun_paths.contains(&wt_ref));
    }

    #[test]
    fn build_commit_tracks_detached_head_and_packed_refs_across_new_commits() {
        let temp = tempfile::tempdir().expect("create temp dir");
        let repo = temp.path().join("packed-repo");
        let (manifest_dir, c1) = init_repo_with_commit(&repo, "feat/packed");

        // Pack all refs so `refs/heads/feat/packed` exists only in `packed-refs`.
        run_git(&repo, &["pack-refs", "--all"]);
        let git_dir = canonical(&repo.join(".git"));
        let loose_ref = git_dir.join("refs/heads/feat/packed");
        let packed_refs = git_dir.join("packed-refs");
        assert!(!loose_ref.exists(), "loose ref must be removed after pack-refs --all");
        assert!(packed_refs.is_file(), "packed-refs must exist after pack-refs --all");

        let packed_info = git_commit::resolve_build_commit(Some(&manifest_dir), None);
        assert_eq!(packed_info.commit.as_deref(), Some(c1.as_str()));
        assert!(packed_info.rerun_paths.contains(&git_dir.join("HEAD")));
        assert!(packed_info.rerun_paths.contains(&packed_refs));
        let watched_ref_dir = packed_info
            .rerun_paths
            .iter()
            .find(|path| path.is_dir() && loose_ref.starts_with(path))
            .cloned()
            .expect("packed ref must watch an existing ancestor directory under refs/");
        assert!(watched_ref_dir.starts_with(git_dir.join("refs")));
        assert!(packed_info.rerun_paths.iter().all(|path| path.exists()));

        // A commit on the packed branch materializes the loose ref inside `watched_ref_dir`.
        let c2 = git_commit_empty(&repo, "commit on packed branch");
        assert_ne!(c1, c2);
        assert!(loose_ref.is_file());
        assert!(loose_ref.starts_with(&watched_ref_dir));

        let after_packed_commit = git_commit::resolve_build_commit(Some(&manifest_dir), None);
        assert_eq!(after_packed_commit.commit.as_deref(), Some(c2.as_str()));
        assert!(after_packed_commit.rerun_paths.contains(&loose_ref));
        assert!(after_packed_commit.rerun_paths.contains(&packed_refs));
        assert_ne!(
            format_client_version("0.2.7", packed_info.commit.as_deref()),
            format_client_version("0.2.7", after_packed_commit.commit.as_deref())
        );

        // Detach HEAD and verify HEAD tracking across a detached commit.
        run_git(&repo, &["checkout", "-q", "--detach", "HEAD"]);
        let head_path = git_dir.join("HEAD");
        let head_before = std::fs::read_to_string(&head_path).expect("read detached HEAD");
        let detached_info = git_commit::resolve_build_commit(Some(&manifest_dir), None);
        assert_eq!(detached_info.commit.as_deref(), Some(c2.as_str()));
        assert_eq!(detached_info.rerun_paths, vec![head_path.clone()]);

        let c3 = git_commit_empty(&repo, "detached commit");
        assert_ne!(c2, c3);
        let head_after = std::fs::read_to_string(&head_path).expect("read detached HEAD after commit");
        assert_ne!(head_before, head_after, "detached HEAD file must change on commit");

        let detached_after = git_commit::resolve_build_commit(Some(&manifest_dir), None);
        assert_eq!(detached_after.commit.as_deref(), Some(c3.as_str()));
        assert_ne!(
            format_client_version("0.2.7", detached_info.commit.as_deref()),
            format_client_version("0.2.7", detached_after.commit.as_deref())
        );
    }

    #[test]
    fn build_commit_falls_back_to_version_only_without_git_or_when_git_missing() {
        // Source archive or rsync copy with no `.git` directory.
        let no_git_dir = tempfile::tempdir().expect("create temp dir without git");
        let manifest_dir = no_git_dir.path().join("crates/horizon-core");
        std::fs::create_dir_all(&manifest_dir).expect("create manifest dir");

        let archive_info = git_commit::resolve_build_commit(Some(&manifest_dir), None);
        assert_eq!(archive_info.commit, None);
        assert!(archive_info.rerun_paths.is_empty());
        assert_eq!(format_client_version("0.2.7", archive_info.commit.as_deref()), "0.2.7");
        assert_eq!(
            git_commit::format_cargo_directives(&archive_info),
            vec![format!("cargo:rerun-if-env-changed={}", git_commit::BUILD_COMMIT_ENV)]
        );

        // Real git repository, but the `git` binary is unavailable.
        let repo_temp = tempfile::tempdir().expect("create temp repo dir");
        let (repo_manifest, _) = init_repo_with_commit(repo_temp.path(), "main");
        let missing_git_info = git_commit::resolve_build_commit_with_git(
            Some(&repo_manifest),
            None,
            OsStr::new("horizon-missing-git-binary-for-test"),
        );
        assert_eq!(missing_git_info.commit, None);
        assert!(missing_git_info.rerun_paths.is_empty());
        assert_eq!(
            git_commit::format_cargo_directives(&missing_git_info),
            vec![format!("cargo:rerun-if-env-changed={}", git_commit::BUILD_COMMIT_ENV)]
        );

        // Unborn repository (git init with zero commits).
        let unborn_temp = tempfile::tempdir().expect("create unborn repo dir");
        run_git(unborn_temp.path(), &["init", "-q", "-b", "main"]);
        let unborn_info = git_commit::resolve_build_commit(Some(unborn_temp.path()), None);
        assert_eq!(unborn_info.commit, None);
        assert!(unborn_info.rerun_paths.is_empty());

        // Missing manifest directory yields version only without failing.
        assert_eq!(
            git_commit::resolve_build_commit(None, None),
            git_commit::BuildCommitInfo::version_only()
        );
    }

    #[test]
    fn build_commit_env_override_wins_and_enforces_short_hex_rule() {
        let repo_temp = tempfile::tempdir().expect("create temp repo dir");
        let (manifest_dir, repo_commit) = init_repo_with_commit(repo_temp.path(), "main");
        let override_sha = if repo_commit == "deadbee" { "cafebab" } else { "deadbee" };

        let valid =
            git_commit::resolve_build_commit(Some(&manifest_dir), Some(OsStr::new(&override_sha.to_uppercase())));
        assert_eq!(valid.commit.as_deref(), Some(override_sha));
        assert!(valid.rerun_paths.is_empty());
        let directives = git_commit::format_cargo_directives(&valid);
        assert_eq!(
            directives,
            vec![
                format!("cargo:rerun-if-env-changed={}", git_commit::BUILD_COMMIT_ENV),
                format!("cargo:rustc-env=HORIZON_GIT_SHORT_COMMIT={override_sha}"),
            ]
        );
        let formatted = format_client_version(env!("CARGO_PKG_VERSION"), valid.commit.as_deref());
        assert_eq!(
            sanitize_client_info_for_log(&formatted, MAX_CLIENT_VERSION_BYTES),
            formatted
        );

        // Max-length (12 hex) override is accepted.
        let max_len = git_commit::resolve_build_commit(Some(&manifest_dir), Some(OsStr::new("0123456789AB")));
        assert_eq!(max_len.commit.as_deref(), Some("0123456789ab"));
        assert!(max_len.rerun_paths.is_empty());

        // Invalid overrides still win over Git (yielding version only, never falling back or failing).
        for invalid in [
            "",
            "   ",
            "abc123",
            "0123456789abc",
            "zzzzzzz",
            "a1b2c3d-dirty",
            "a1b2c3d+meta",
            " a1b2c3d",
            "a1b2c3d ",
            "a1b2c3d\n",
            "a1b2c3d\ninjected",
            "a1b2c3ö",
        ] {
            let resolved = git_commit::resolve_build_commit(Some(&manifest_dir), Some(OsStr::new(invalid)));
            assert_eq!(
                resolved.commit, None,
                "invalid override {invalid:?} must produce version-only"
            );
            assert!(
                resolved.rerun_paths.is_empty(),
                "invalid override {invalid:?} must emit no git rerun paths"
            );
            assert_eq!(git_commit::sanitize_commit_hex(invalid), None);
        }
    }
}
