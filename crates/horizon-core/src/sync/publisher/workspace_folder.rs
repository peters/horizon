use std::io::ErrorKind;
use std::path::Path;

use horizon_sync_protocol::{BoardAction, BoardActionKind};

/// Check the requested folder on the home before the UI can use it.
pub(super) fn prepare(action: &mut BoardAction) -> Option<&'static str> {
    let Some(BoardActionKind::CreateWorkspace(workspace)) = &mut action.action else {
        return None;
    };
    if workspace.cwd.is_empty() {
        return None;
    }
    let reason = check_folder(Path::new(&workspace.cwd)).err()?;
    workspace.cwd.clear();
    Some(reason)
}

fn check_folder(path: &Path) -> Result<(), &'static str> {
    if !path.is_absolute() {
        return Err("Used the default folder because the home path is relative.");
    }
    // Opening "." requires both search access to the folder and permission to list it.
    std::fs::read_dir(path.join("."))
        .map(drop)
        .map_err(|error| match error.kind() {
            ErrorKind::NotFound => "Used the default folder because the home path does not exist.",
            ErrorKind::NotADirectory => "Used the default folder because the home path is not a directory.",
            ErrorKind::PermissionDenied => "Used the default folder because Horizon cannot access the home directory.",
            _ => "Used the default folder because Horizon cannot read the home directory.",
        })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use horizon_sync_protocol::CreateWorkspaceAction;
    use tempfile::tempdir;

    use super::*;

    fn prepare_folder(path: &str) -> (String, Option<&'static str>) {
        let mut action = BoardAction {
            action: Some(BoardActionKind::CreateWorkspace(CreateWorkspaceAction {
                cwd: path.into(),
                ..Default::default()
            })),
        };
        let notice = prepare(&mut action);
        let Some(BoardActionKind::CreateWorkspace(workspace)) = action.action else {
            panic!("expected create workspace");
        };
        (workspace.cwd, notice)
    }

    #[test]
    fn sync_workspace_keeps_a_readable_home_folder_or_an_empty_default() {
        let temp = tempdir().unwrap();
        let path = temp.path().to_str().unwrap();
        assert_eq!(prepare_folder(path), (path.into(), None));
        assert_eq!(prepare_folder(""), (String::new(), None));
    }

    #[test]
    fn sync_workspace_uses_the_default_and_reports_why_a_folder_is_unusable() {
        let temp = tempdir().unwrap();
        let file = temp.path().join("file");
        fs::write(&file, b"fixture").unwrap();
        for (path, reason) in [
            (Path::new("relative").to_owned(), "relative"),
            (temp.path().join("missing"), "does not exist"),
            (file, "not a directory"),
        ] {
            let (cwd, notice) = prepare_folder(path.to_str().unwrap());
            assert!(cwd.is_empty());
            assert!(notice.unwrap().contains(reason));
        }
    }

    #[test]
    fn sync_workspace_checks_directory_access_as_the_home_process_user() {
        let temp = tempdir().unwrap();
        let folder = temp.path().join("restricted");
        fs::create_dir(&folder).unwrap();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o000)).unwrap();
        let path = folder.to_str().unwrap();
        let (cwd, notice) = prepare_folder(path);
        if fs::read_dir(&folder).is_err() {
            assert!(cwd.is_empty());
            assert!(notice.unwrap().contains("cannot access"));
        } else {
            // A privileged home process can read a mode-000 directory.
            assert_eq!((cwd.as_str(), notice), (path, None));
        }
    }
}
