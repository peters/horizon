#![forbid(unsafe_code)]

use std::path::Path;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=HORIZON_BUILD_COMMIT");
    emit_git_rerun_hints();

    if let Some(commit) = read_short_commit() {
        println!("cargo:rustc-env=HORIZON_GIT_SHORT_COMMIT={commit}");
    }
}

fn read_short_commit() -> Option<String> {
    if let Ok(raw) = std::env::var("HORIZON_BUILD_COMMIT")
        && let Some(clean) = sanitize_commit_hex(&raw)
    {
        return Some(clean);
    }
    let output = Command::new("git")
        .args(["rev-parse", "--short=7", "HEAD"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    sanitize_commit_hex(&text)
}

fn sanitize_commit_hex(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if (7..=12).contains(&trimmed.len()) && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(trimmed.to_ascii_lowercase())
    } else {
        None
    }
}

fn emit_git_rerun_hints() {
    let Ok(manifest_dir) = std::env::var("CARGO_MANIFEST_DIR") else {
        return;
    };
    let git_dir = Path::new(&manifest_dir).join("../../.git");
    let head = git_dir.join("HEAD");
    if head.is_file() {
        println!("cargo:rerun-if-changed={}", head.display());
        if let Ok(contents) = std::fs::read_to_string(&head)
            && let Some(ref_rel) = contents.trim().strip_prefix("ref: ")
        {
            let ref_path = git_dir.join(ref_rel);
            if ref_path.is_file() {
                println!("cargo:rerun-if-changed={}", ref_path.display());
            }
        }
    }
}
