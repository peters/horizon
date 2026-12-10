#![forbid(unsafe_code)]

#[path = "build/git_commit.rs"]
mod git_commit;

use std::path::PathBuf;

fn main() {
    let manifest_dir = std::env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from);
    let override_commit = std::env::var_os(git_commit::BUILD_COMMIT_ENV);
    let info = git_commit::resolve_build_commit(manifest_dir.as_deref(), override_commit.as_deref());
    for directive in git_commit::format_cargo_directives(&info) {
        println!("{directive}");
    }
}
