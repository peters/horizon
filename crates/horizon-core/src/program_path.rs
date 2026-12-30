//! The path of the program file of this process.

use std::io;
use std::path::PathBuf;

/// What Linux adds to the path of a program file that is no longer on the disk.
const REPLACED_SUFFIX: &str = " (deleted)";

/// The path at which another process can start the program of this process.
///
/// An update replaces the program file while this process runs. Linux then names
/// the old file `<path> (deleted)`, and the new build is at `<path>`.
///
/// # Errors
///
/// Returns why the system does not name the program of this process.
pub fn installed_program() -> io::Result<PathBuf> {
    std::env::current_exe().map(installed_path)
}

fn installed_path(program: PathBuf) -> PathBuf {
    if !program.exists()
        && let Some(path) = program.to_str().and_then(|path| path.strip_suffix(REPLACED_SUFFIX))
    {
        return PathBuf::from(path);
    }
    program
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_on_the_disk_keeps_its_path() {
        let folder = tempfile::tempdir().expect("folder");
        for name in ["horizon", "horizon (deleted)"] {
            let program = folder.path().join(name);
            std::fs::write(&program, "").expect("program");
            assert_eq!(installed_path(program.clone()), program);
        }
    }

    #[test]
    fn a_missing_program_without_the_suffix_keeps_its_path() {
        let program = PathBuf::from("/nonexistent/horizon");
        assert_eq!(installed_path(program.clone()), program);
    }

    // Only Linux adds a suffix to the path of a replaced program.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_replaced_program_gives_the_path_of_the_new_build() {
        use std::process::{Command, Stdio};

        let folder = tempfile::tempdir().expect("folder");
        let folder = folder.path().canonicalize().expect("real folder");
        let program = folder.join("horizon");
        // `cp` holds the write handle, so no fork of another test can keep it
        // open and make the start fail with "text file busy".
        let copied = Command::new("cp").args(["-L", "/bin/sh"]).arg(&program).status();
        assert!(copied.expect("cp").success());
        let mut child = Command::new(&program)
            .args(["-c", "read line"])
            .stdin(Stdio::piped())
            .spawn()
            .expect("running program");
        let new_build = folder.join("horizon.new");
        std::fs::write(&new_build, "new build").expect("new build");
        std::fs::rename(&new_build, &program).expect("replace");

        let named = std::fs::read_link(format!("/proc/{}/exe", child.id()));
        drop(child.stdin.take());
        child.wait().expect("end");

        let named = named.expect("name of the running program");
        assert!(!named.exists(), "{}", named.display());
        assert_eq!(installed_path(named), program);
    }
}
