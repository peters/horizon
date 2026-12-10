use std::ffi::OsStr;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Component, Path, PathBuf};
use std::process::Command;

/// Environment variable that overrides Git commit detection at build time.
pub const BUILD_COMMIT_ENV: &str = "HORIZON_BUILD_COMMIT";

/// Minimum accepted length for a short Git commit hex string.
pub const MIN_SHORT_COMMIT_LEN: usize = 7;

/// Maximum accepted length for a short Git commit hex string.
pub const MAX_SHORT_COMMIT_LEN: usize = 12;

/// Maximum symbolic ref hops followed from `HEAD`.
const MAX_SYMREF_HOPS: usize = 8;

/// Git repository environment overrides cleared before running `git` so resolution
/// strictly inspects `working_dir` even inside Git hooks or worktree tools.
const CLEARED_GIT_ENV_VARS: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
];

/// Output of build-time commit resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildCommitInfo {
    /// Validated lowercase short hex commit (`7..=12` ASCII hex characters), or `None`
    /// for a version-only build.
    pub commit: Option<String>,
    /// Existing Git metadata paths that Cargo must watch (`cargo:rerun-if-changed=...`)
    /// so a later commit invalidates `commit`. Empty when `commit` comes from
    /// `HORIZON_BUILD_COMMIT` or when no commit is reported.
    pub rerun_paths: Vec<PathBuf>,
}

impl BuildCommitInfo {
    /// Build info with no commit suffix and no Git rerun paths (version only).
    #[must_use]
    pub const fn version_only() -> Self {
        Self {
            commit: None,
            rerun_paths: Vec::new(),
        }
    }
}

/// Resolve the build commit and Cargo rerun paths for `working_dir` using `git` on `PATH`.
#[must_use]
pub fn resolve_build_commit(working_dir: Option<&Path>, override_commit: Option<&OsStr>) -> BuildCommitInfo {
    resolve_build_commit_with_git(working_dir, override_commit, OsStr::new("git"))
}

/// Resolve the build commit and Cargo rerun paths using an explicit `git_program` binary.
///
/// - When `override_commit` is `Some(raw)`, it wins over Git: `raw` must be valid UTF-8
///   short ASCII hex (`7..=12` characters, lowercased). Invalid values produce a
///   version-only result without falling back to Git and without failing the build.
/// - When `override_commit` is `None`, Git resolves `--git-dir` (for `HEAD`),
///   `--git-common-dir` (for `refs/...` and `packed-refs`), and `--short=7 HEAD`.
/// - If Git is missing, `working_dir` has no `.git` repository (for example a source
///   archive or file copy without `.git`), or tracking paths cannot be resolved, this
///   returns [`BuildCommitInfo::version_only`] so a build never embeds a stale commit.
#[must_use]
pub fn resolve_build_commit_with_git(
    working_dir: Option<&Path>,
    override_commit: Option<&OsStr>,
    git_program: &OsStr,
) -> BuildCommitInfo {
    if let Some(raw_override) = override_commit {
        return BuildCommitInfo {
            commit: raw_override.to_str().and_then(sanitize_commit_hex),
            rerun_paths: Vec::new(),
        };
    }

    let Some(dir) = working_dir else {
        return BuildCommitInfo::version_only();
    };

    resolve_from_git(dir, git_program).unwrap_or_else(BuildCommitInfo::version_only)
}

/// Format the Cargo build-script directives for `info`.
#[must_use]
pub fn format_cargo_directives(info: &BuildCommitInfo) -> Vec<String> {
    let mut directives = Vec::with_capacity(info.rerun_paths.len() + 2);
    directives.push(format!("cargo:rerun-if-env-changed={BUILD_COMMIT_ENV}"));
    for path in &info.rerun_paths {
        directives.push(format!("cargo:rerun-if-changed={}", path.display()));
    }
    if let Some(commit) = &info.commit {
        directives.push(format!("cargo:rustc-env=HORIZON_GIT_SHORT_COMMIT={commit}"));
    }
    directives
}

/// Validate a short hex commit string (`7..=12` ASCII hex characters, normalized lowercase).
///
/// Rejects whitespace, control characters, non-ASCII, and non-hex characters so the value
/// always satisfies the `Hello.client_version` wire character rule.
#[must_use]
pub fn sanitize_commit_hex(raw: &str) -> Option<String> {
    if (MIN_SHORT_COMMIT_LEN..=MAX_SHORT_COMMIT_LEN).contains(&raw.len()) && raw.bytes().all(|b| b.is_ascii_hexdigit())
    {
        Some(raw.to_ascii_lowercase())
    } else {
        None
    }
}

fn resolve_from_git(working_dir: &Path, git_program: &OsStr) -> Option<BuildCommitInfo> {
    let git_dir_raw = run_git(git_program, working_dir, &["rev-parse", "--git-dir"])?;
    let git_common_dir_raw = run_git(git_program, working_dir, &["rev-parse", "--git-common-dir"])?;
    let short_commit_raw = run_git(git_program, working_dir, &["rev-parse", "--short=7", "HEAD"])?;

    let commit = sanitize_commit_hex(strip_trailing_line_ending(&short_commit_raw))?;
    let git_dir = resolve_git_path(working_dir, &git_dir_raw)?;
    let git_common_dir = resolve_git_path(working_dir, &git_common_dir_raw)?;
    let rerun_paths = collect_git_rerun_paths(&git_dir, &git_common_dir)?;

    Some(BuildCommitInfo {
        commit: Some(commit),
        rerun_paths,
    })
}

fn run_git(git_program: &OsStr, working_dir: &Path, args: &[&str]) -> Option<String> {
    let mut command = Command::new(git_program);
    command.current_dir(working_dir).args(args);
    for var in CLEARED_GIT_ENV_VARS {
        command.env_remove(var);
    }
    let output = command.output().ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}

fn strip_trailing_line_ending(raw: &str) -> &str {
    raw.strip_suffix("\r\n")
        .or_else(|| raw.strip_suffix('\n'))
        .or_else(|| raw.strip_suffix('\r'))
        .unwrap_or(raw)
}

fn resolve_git_path(working_dir: &Path, raw: &str) -> Option<PathBuf> {
    let trimmed = strip_trailing_line_ending(raw);
    if trimmed.is_empty() || trimmed.contains('\n') || trimmed.contains('\r') {
        return None;
    }
    let candidate = PathBuf::from(trimmed);
    let joined = if candidate.is_absolute() {
        candidate
    } else {
        working_dir.join(candidate)
    };
    Some(std::fs::canonicalize(&joined).unwrap_or(joined))
}

fn collect_git_rerun_paths(git_dir: &Path, git_common_dir: &Path) -> Option<Vec<PathBuf>> {
    let head_path = git_dir.join("HEAD");
    if !head_path.is_file() {
        return None;
    }
    let head_contents = std::fs::read_to_string(&head_path).ok()?;
    let mut rerun_paths = Vec::new();
    push_unique_clean_path(&mut rerun_paths, head_path)?;

    let head_trimmed = head_contents.trim();
    if is_git_oid_hex(head_trimmed) {
        return Some(rerun_paths);
    }

    let mut current_ref = parse_symref_target(head_trimmed)?.to_string();
    let packed_refs = git_common_dir.join("packed-refs");
    let has_packed_refs = packed_refs.is_file();
    if has_packed_refs {
        push_unique_clean_path(&mut rerun_paths, packed_refs.clone())?;
    }

    for _ in 0..MAX_SYMREF_HOPS {
        let per_worktree = is_per_worktree_ref(&current_ref);
        let base_dir = if per_worktree { git_dir } else { git_common_dir };
        let loose_ref = base_dir.join(&current_ref);
        if loose_ref.is_file() {
            let ref_contents = std::fs::read_to_string(&loose_ref).ok()?;
            push_unique_clean_path(&mut rerun_paths, loose_ref)?;
            let trimmed = ref_contents.trim();
            if let Some(next_ref) = parse_symref_target(trimmed) {
                current_ref = next_ref.to_string();
                continue;
            }
            return is_git_oid_hex(trimmed).then_some(rerun_paths);
        }

        if current_ref == "refs/heads/.invalid"
            && let Some(reftables) = existing_reftable_lists(git_dir, git_common_dir)
        {
            for path in reftables {
                push_unique_clean_path(&mut rerun_paths, path)?;
            }
            return Some(rerun_paths);
        }

        if !per_worktree && has_packed_refs && packed_refs_contains_ref(&packed_refs, &current_ref) {
            // A later commit on a packed branch creates the loose ref file without modifying
            // `HEAD` or `packed-refs`. Watching the nearest existing ancestor under `refs/`
            // lets Cargo detect the newly created loose ref without triggering spurious
            // rebuilds on missing files.
            let watch_dir = nearest_existing_dir(&loose_ref, &git_common_dir.join("refs"))?;
            push_unique_clean_path(&mut rerun_paths, watch_dir)?;
            return Some(rerun_paths);
        }

        return None;
    }

    None
}

fn push_unique_clean_path(paths: &mut Vec<PathBuf>, path: PathBuf) -> Option<()> {
    let text = path.to_str()?;
    if text.is_empty() || text.contains('\n') || text.contains('\r') {
        return None;
    }
    if !paths.contains(&path) {
        paths.push(path);
    }
    Some(())
}

fn is_git_oid_hex(raw: &str) -> bool {
    matches!(raw.len(), 40 | 64) && raw.bytes().all(|b| b.is_ascii_hexdigit())
}

fn parse_symref_target(trimmed_line: &str) -> Option<&str> {
    let target = trimmed_line.strip_prefix("ref:")?.trim();
    is_safe_relative_ref_path(target).then_some(target)
}

fn is_safe_relative_ref_path(target: &str) -> bool {
    if target.is_empty()
        || target.starts_with('/')
        || target.contains('\\')
        || target.bytes().any(|b| b.is_ascii_control())
    {
        return false;
    }
    let mut has_component = false;
    for component in Path::new(target).components() {
        match component {
            Component::Normal(_) => has_component = true,
            _ => return false,
        }
    }
    has_component
}

fn is_per_worktree_ref(ref_name: &str) -> bool {
    ref_name == "HEAD"
        || ref_name.starts_with("refs/bisect/")
        || ref_name.starts_with("refs/worktree/")
        || ref_name.starts_with("refs/rewritten/")
}

fn existing_reftable_lists(git_dir: &Path, git_common_dir: &Path) -> Option<Vec<PathBuf>> {
    let mut found = Vec::new();
    for dir in [git_dir, git_common_dir] {
        let candidate = dir.join("reftable").join("tables.list");
        if candidate.is_file() && !found.contains(&candidate) {
            found.push(candidate);
        }
    }
    (!found.is_empty()).then_some(found)
}

fn packed_refs_contains_ref(packed_refs: &Path, ref_name: &str) -> bool {
    let Ok(file) = File::open(packed_refs) else {
        return false;
    };
    let reader = BufReader::new(file);
    for line in reader.lines() {
        let Ok(line) = line else {
            return false;
        };
        let trimmed = line.trim_end_matches('\r');
        if trimmed.starts_with('#') || trimmed.starts_with('^') {
            continue;
        }
        if let Some((oid, name)) = trimmed.split_once(' ')
            && is_git_oid_hex(oid)
            && name == ref_name
        {
            return true;
        }
    }
    false
}

fn nearest_existing_dir(loose_ref: &Path, refs_root: &Path) -> Option<PathBuf> {
    if !refs_root.is_dir() {
        return None;
    }
    let mut candidate = loose_ref.parent()?;
    while candidate.starts_with(refs_root) {
        if candidate.is_dir() {
            return Some(candidate.to_path_buf());
        }
        if candidate == refs_root {
            break;
        }
        candidate = candidate.parent()?;
    }
    None
}
