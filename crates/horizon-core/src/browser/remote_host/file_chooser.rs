//! Local file selection and bounded SSH staging for a remote browser host panel.
//!
//! A profile host runs headless on another machine without a UI consumer for
//! native file dialogs. When a person clicks a visible `<input type="file">` on
//! a host page or triggers the panel's Upload action, the panel queries the
//! page's file inputs through the MCP channel, opens Horizon's local file
//! chooser modal via [`browserctl_core::FileChooserHandle::relay_open`],
//! validates the chosen local files on the pump thread, streams them into a
//! private `0700` staging directory under the remote runtime root, calls
//! `browser_act` `set_files`, and removes the staging directory immediately
//! after the call completes.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use browserctl_core::{FileAcceptPolicy, FileChooserAnswer, FrameSlot, MAX_ATTACHMENT_FILES};
use serde_json::{Value, json};

use super::client::{ClientError, McpClient};

/// Folder under the remote runtime root that holds staged copies for one call.
/// Matches `browserctl_mcp::remote::STAGING_DIR`.
const STAGING_DIR: &str = "browser-staging";

/// Largest single file and largest total payload staged for one upload (512 MiB).
pub(super) const MAX_STAGED_BYTES: u64 = 512 * 1024 * 1024;

/// Maximum length of a sanitized staged filename.
const MAX_STAGED_NAME_LEN: usize = 120;

/// Monotonic counter so two staging calls in the same process never share a directory.
static NEXT_STAGE: AtomicU64 = AtomicU64::new(0);

/// Stages local files onto the remote host for one `set_files` call and removes
/// the staging directory after the call finishes.
pub(super) trait HostStager: Send {
    fn create_directory(&self, parent: &str, directory: &str) -> Result<(), String>;
    fn stage_file(&self, file: &Path, directory: &str, subdirectory: usize, name: &str) -> Result<(), String>;
    fn remove_directory(&self, directory: &str);
    fn remote_root(&self) -> &Path;
}

/// Production stager backed by `browserctl_control::remote_host` over SSH.
pub(super) struct SshStager {
    target: String,
    root: PathBuf,
}

impl SshStager {
    pub(super) fn new(target: String, root: PathBuf) -> Self {
        Self { target, root }
    }
}

impl HostStager for SshStager {
    fn create_directory(&self, parent: &str, directory: &str) -> Result<(), String> {
        browserctl_control::remote_host::create_directory(&self.target, parent, directory)
            .map_err(|error| format!("the remote staging failed ({error})"))
    }

    fn stage_file(&self, file: &Path, directory: &str, subdirectory: usize, name: &str) -> Result<(), String> {
        match browserctl_control::remote_host::stage(&self.target, file, directory, subdirectory, name) {
            Ok(output) if output.succeeded() => Ok(()),
            Ok(output) => Err(format!("the remote host refused the copy ({})", output.stderr)),
            Err(error) => Err(format!("the remote copy failed ({error})")),
        }
    }

    fn remove_directory(&self, directory: &str) {
        browserctl_control::remote_host::remove_directory(&self.target, directory);
    }

    fn remote_root(&self) -> &Path {
        &self.root
    }
}

/// Bounding box of a file input in CSS pixels of the page viewport.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct FileInputBounds {
    pub(super) x: f64,
    pub(super) y: f64,
    pub(super) width: f64,
    pub(super) height: f64,
}

impl FileInputBounds {
    pub(super) fn contains(self, x: f64, y: f64) -> bool {
        self.width > 0.0
            && self.height > 0.0
            && x >= self.x
            && x < self.x + self.width
            && y >= self.y
            && y < self.y + self.height
    }
}

/// One enabled `<input type="file">` reported by `browser_query`.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct FileInputTarget {
    pub(super) reference: String,
    pub(super) visible: bool,
    pub(super) bounds: Option<FileInputBounds>,
    pub(super) accept: String,
    pub(super) accept_truncated: bool,
    pub(super) multiple: bool,
}

/// An open relayed file chooser waiting for the person's answer.
#[derive(Clone, Debug)]
pub(super) struct PendingChooser {
    pub(super) request_id: u64,
    pub(super) target: FileInputTarget,
}

/// Outcome of polling an active [`PendingChooser`].
pub(super) enum ChooserStep {
    /// No answer yet; keep waiting.
    Waiting,
    /// The person cancelled or the upload succeeded; chooser is closed.
    Finished,
    /// The upload failed validation, staging, or was refused by the host;
    /// the modal remains open with the error message.
    Retrying,
    /// A transport failure ended the channel.
    TransportFailed(ClientError),
}

/// Parse enabled `input[type=file]` targets from a `browser_query` structured result.
pub(super) fn parse_file_inputs(value: &Value) -> Vec<FileInputTarget> {
    let Some(nodes) = value.get("nodes").and_then(Value::as_array) else {
        return Vec::new();
    };
    nodes.iter().filter_map(parse_node).collect()
}

fn parse_node(node: &Value) -> Option<FileInputTarget> {
    let reference = node.get("ref")?.as_str()?.trim();
    if reference.is_empty() {
        return None;
    }
    let enabled = node.get("enabled").and_then(Value::as_bool).unwrap_or(true);
    if !enabled {
        return None;
    }
    let file_input = node.get("file_input")?.as_object()?;
    let visible = node.get("visible").and_then(Value::as_bool).unwrap_or(false);
    let bounds = node.get("bounds").and_then(parse_bounds);
    let accept = file_input
        .get("accept")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let accept_truncated = file_input
        .get("accept_truncated")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let multiple = file_input.get("multiple").and_then(Value::as_bool).unwrap_or(false);
    Some(FileInputTarget {
        reference: reference.to_string(),
        visible,
        bounds,
        accept,
        accept_truncated,
        multiple,
    })
}

fn parse_bounds(bounds: &Value) -> Option<FileInputBounds> {
    let x = bounds.get("x")?.as_f64()?;
    let y = bounds.get("y")?.as_f64()?;
    let width = bounds.get("width")?.as_f64()?;
    let height = bounds.get("height")?.as_f64()?;
    if !(x.is_finite() && y.is_finite() && width.is_finite() && height.is_finite()) {
        return None;
    }
    Some(FileInputBounds { x, y, width, height })
}

/// Choose the file input whose visible bounds contain `(x, y)`.
pub(super) fn pick_for_point(inputs: &[FileInputTarget], x: f64, y: f64) -> Option<FileInputTarget> {
    inputs
        .iter()
        .find(|input| input.visible && input.bounds.is_some_and(|bounds| bounds.contains(x, y)))
        .cloned()
}

/// Choose the default file input for a toolbar Upload action: prefer the first
/// visible enabled input, falling back to the first enabled input (many sites
/// hide `<input type="file">` behind a styled button).
pub(super) fn pick_default(inputs: &[FileInputTarget]) -> Option<FileInputTarget> {
    inputs
        .iter()
        .find(|input| input.visible)
        .or_else(|| inputs.first())
        .cloned()
}

/// Query `input[type=file]` on the remote host page.
pub(super) fn query_file_inputs(
    client: &mut McpClient,
    panel_id: &str,
    timeout: Duration,
) -> Result<Vec<FileInputTarget>, ClientError> {
    let result = client.call(
        "browser_query",
        &json!({ "panel_id": panel_id, "selector": "input[type=file]" }),
        timeout,
    )?;
    Ok(parse_file_inputs(&result.value))
}

/// Open Horizon's local file chooser modal for `target` and track it.
pub(super) fn open_chooser(frames: &FrameSlot, target: FileInputTarget, url: &str) -> PendingChooser {
    let accept = if target.accept_truncated {
        String::new()
    } else {
        target.accept.clone()
    };
    let origin = display_origin(url);
    let request_id = frames.file_chooser().relay_open(target.multiple, accept, origin);
    PendingChooser { request_id, target }
}

/// Close an open chooser, if any.
pub(super) fn close_chooser(frames: &FrameSlot, pending: &mut Option<PendingChooser>) {
    if let Some(active) = pending.take() {
        frames.file_chooser().relay_close(active.request_id);
    }
}

/// Poll the active chooser for an answer; if files were chosen, validate them,
/// stage them on the remote host, call `browser_act` `set_files`, and remove
/// the staging directory before returning.
pub(super) fn poll_chooser(
    client: &mut McpClient,
    stager: Option<&dyn HostStager>,
    frames: &FrameSlot,
    panel_id: &str,
    pending: &mut Option<PendingChooser>,
    timeout: Duration,
) -> ChooserStep {
    let Some(active) = pending.as_ref() else {
        return ChooserStep::Waiting;
    };
    let Some(answer) = frames.file_chooser().relay_take_answer(active.request_id) else {
        return ChooserStep::Waiting;
    };
    let request_id = active.request_id;
    let target = active.target.clone();
    match answer {
        FileChooserAnswer::Cancel => {
            close_chooser(frames, pending);
            ChooserStep::Finished
        }
        FileChooserAnswer::Files(paths) => {
            let Some(stager) = stager else {
                frames.file_chooser().relay_fail(
                    request_id,
                    "This panel has no staging channel for file uploads.".to_string(),
                );
                return ChooserStep::Retrying;
            };
            match stage_and_set_files(client, stager, panel_id, &target, &paths, timeout) {
                Ok(()) => {
                    close_chooser(frames, pending);
                    ChooserStep::Finished
                }
                Err(UploadError::Recoverable(reason)) => {
                    frames.file_chooser().relay_fail(request_id, reason);
                    ChooserStep::Retrying
                }
                Err(UploadError::Transport(error)) => {
                    close_chooser(frames, pending);
                    ChooserStep::TransportFailed(error)
                }
            }
        }
    }
}

enum UploadError {
    Recoverable(String),
    Transport(ClientError),
}

fn stage_and_set_files(
    client: &mut McpClient,
    stager: &dyn HostStager,
    panel_id: &str,
    target: &FileInputTarget,
    paths: &[PathBuf],
    timeout: Duration,
) -> Result<(), UploadError> {
    validate_files(paths, target).map_err(UploadError::Recoverable)?;
    let directory = staging_directory(stager.remote_root());
    let parent = Path::new(&directory)
        .parent()
        .map_or_else(|| directory.clone(), |parent| parent.to_string_lossy().into_owned());
    stager
        .create_directory(&parent, &directory)
        .map_err(UploadError::Recoverable)?;
    // Guard ensures the remote staging directory is removed on every exit path:
    // staging failure, host refusal, transport error, or success.
    let _cleanup = StagingGuard {
        stager,
        directory: directory.clone(),
    };
    let mut remote_paths = Vec::with_capacity(paths.len());
    for (index, path) in paths.iter().enumerate() {
        let name = staged_name(path);
        stager
            .stage_file(path, &directory, index, &name)
            .map_err(UploadError::Recoverable)?;
        remote_paths.push(format!("{directory}/{index}/{name}"));
    }
    let arguments = json!({
        "panel_id": panel_id,
        "action": "set_files",
        "ref": target.reference,
        "files": remote_paths,
    });
    match client.call("browser_act", &arguments, timeout) {
        Ok(_) => Ok(()),
        Err(ClientError::Refused(reason)) => Err(UploadError::Recoverable(reason)),
        Err(error) => Err(UploadError::Transport(error)),
    }
}

struct StagingGuard<'a> {
    stager: &'a dyn HostStager,
    directory: String,
}

impl Drop for StagingGuard<'_> {
    fn drop(&mut self) {
        self.stager.remove_directory(&self.directory);
    }
}

/// Validate chosen local files on the pump thread before any byte leaves this
/// computer: regular files only, bounded count and total size, and matching
/// the input's `accept` policy when not truncated.
pub(super) fn validate_files(paths: &[PathBuf], target: &FileInputTarget) -> Result<(), String> {
    if paths.is_empty() {
        return Err("Choose at least one file for this upload.".to_string());
    }
    if !target.multiple && paths.len() > 1 {
        return Err("Choose one file for this upload.".to_string());
    }
    if paths.len() > MAX_ATTACHMENT_FILES {
        return Err(format!("Select at most {MAX_ATTACHMENT_FILES} files for one upload."));
    }
    let accept_policy =
        (!target.accept.is_empty() && !target.accept_truncated).then(|| FileAcceptPolicy::new(&target.accept));
    let mut total_bytes = 0u64;
    for path in paths {
        if let Some(policy) = &accept_policy
            && !policy.allows(path)
        {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            return Err(format!("{name} does not match the accepted file types."));
        }
        let metadata = std::fs::metadata(path).map_err(|error| format!("Cannot read {}: {error}", path.display()))?;
        if !metadata.is_file() {
            return Err(format!(
                "Select regular files, not folders or devices: {}",
                path.display()
            ));
        }
        let size = metadata.len();
        if size > MAX_STAGED_BYTES {
            return Err(format!(
                "{} exceeds the {} MiB upload limit.",
                path.display(),
                MAX_STAGED_BYTES / (1024 * 1024)
            ));
        }
        total_bytes = total_bytes.saturating_add(size);
        if total_bytes > MAX_STAGED_BYTES {
            return Err(format!(
                "Selected files exceed the {} MiB upload limit.",
                MAX_STAGED_BYTES / (1024 * 1024)
            ));
        }
    }
    Ok(())
}

/// Unique remote staging directory under `<remote_root>/browser-staging`.
/// Uses only process ID, monotonic counter, and timestamp — never untrusted
/// page text or user filenames.
fn staging_directory(remote_root: &Path) -> String {
    let count = NEXT_STAGE.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let call = format!("panel-{}-{count}-{nanos}", std::process::id());
    remote_root.join(STAGING_DIR).join(call).to_string_lossy().into_owned()
}

/// Safe filename for remote staging: keeps ASCII alphanumerics, `.`, `-`, `_`,
/// replaces other characters with `_`, caps length, and maps `.`/`..`/empty to
/// `"file"`.
pub(super) fn staged_name(path: &Path) -> String {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let safe: String = name
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_') {
                character
            } else {
                '_'
            }
        })
        .take(MAX_STAGED_NAME_LEN)
        .collect();
    if safe.trim_matches('.').is_empty() {
        "file".to_string()
    } else {
        safe
    }
}

/// Extract a concise origin label (`scheme://host[:port]`) for the file chooser
/// modal status line.
pub(super) fn display_origin(url: &str) -> String {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.starts_with("data:") || trimmed.starts_with("about:") {
        return "this page".to_string();
    }
    if let Some(scheme_end) = trimmed.find("://") {
        let rest = &trimmed[scheme_end + 3..];
        let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let origin = &trimmed[..scheme_end + 3 + authority_end];
        if !origin.is_empty() {
            return origin.chars().take(120).collect();
        }
    }
    trimmed.chars().take(120).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(multiple: bool, accept: &str) -> FileInputTarget {
        FileInputTarget {
            reference: "node-1".to_string(),
            visible: true,
            bounds: Some(FileInputBounds {
                x: 10.0,
                y: 20.0,
                width: 100.0,
                height: 30.0,
            }),
            accept: accept.to_string(),
            accept_truncated: false,
            multiple,
        }
    }

    #[test]
    fn parse_file_inputs_filters_disabled_and_non_file_nodes() {
        let value = json!({
            "nodes": [
                {
                    "ref": "node-1",
                    "enabled": true,
                    "visible": true,
                    "bounds": { "x": 10.0, "y": 20.0, "width": 120.0, "height": 32.0 },
                    "file_input": { "accept": ".pdf", "accept_truncated": false, "multiple": false, "files": 0 }
                },
                {
                    "ref": "node-disabled",
                    "enabled": false,
                    "visible": true,
                    "bounds": { "x": 10.0, "y": 60.0, "width": 120.0, "height": 32.0 },
                    "file_input": { "accept": "", "accept_truncated": false, "multiple": true, "files": 0 }
                },
                {
                    "ref": "node-hidden",
                    "enabled": true,
                    "visible": false,
                    "file_input": { "accept": "image/*", "accept_truncated": false, "multiple": true, "files": 0 }
                },
                {
                    "ref": "node-button",
                    "enabled": true,
                    "visible": true
                }
            ]
        });
        let inputs = parse_file_inputs(&value);
        assert_eq!(inputs.len(), 2);
        assert_eq!(inputs[0].reference, "node-1");
        assert!(inputs[0].visible);
        assert_eq!(inputs[0].accept, ".pdf");
        assert!(!inputs[0].multiple);
        assert_eq!(inputs[1].reference, "node-hidden");
        assert!(!inputs[1].visible);
        assert!(inputs[1].multiple);
        assert_eq!(
            pick_for_point(&inputs, 50.0, 35.0).map(|t| t.reference),
            Some("node-1".into())
        );
        assert_eq!(pick_for_point(&inputs, 130.0, 35.0), None);
        assert_eq!(pick_default(&inputs).map(|t| t.reference), Some("node-1".into()));
        assert_eq!(
            pick_default(&inputs[1..]).map(|t| t.reference),
            Some("node-hidden".into())
        );
    }

    #[test]
    fn staged_name_sanitizes_unsafe_characters_and_dot_segments() {
        assert_eq!(staged_name(Path::new("/work/report 2026.pdf")), "report_2026.pdf");
        assert_eq!(staged_name(Path::new("/work/a;rm -rf /")), "a_rm_-rf_");
        assert_eq!(staged_name(Path::new("/work/..")), "file");
        assert_eq!(staged_name(Path::new(".")), "file");
        assert_eq!(staged_name(Path::new("/work/...")), "file");
        assert_eq!(staged_name(Path::new("/work/.hidden")), ".hidden");
    }

    #[test]
    fn display_origin_extracts_scheme_and_authority() {
        assert_eq!(
            display_origin("https://mail.example.com/inbox?a=1#b"),
            "https://mail.example.com"
        );
        assert_eq!(display_origin("http://127.0.0.1:8080/upload"), "http://127.0.0.1:8080");
        assert_eq!(display_origin("data:text/html,<input type=file>"), "this page");
        assert_eq!(display_origin(""), "this page");
    }

    #[test]
    fn validate_files_rejects_empty_directories_mismatched_types_and_extra_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pdf = dir.path().join("report.pdf");
        let png = dir.path().join("photo.png");
        let folder = dir.path().join("sub");
        std::fs::write(&pdf, b"pdf").expect("pdf");
        std::fs::write(&png, b"png").expect("png");
        std::fs::create_dir(&folder).expect("folder");

        let single_pdf = target(false, ".pdf");
        assert!(validate_files(&[], &single_pdf).is_err());
        assert!(validate_files(std::slice::from_ref(&pdf), &single_pdf).is_ok());
        assert!(validate_files(&[pdf.clone(), pdf.clone()], &single_pdf).is_err());
        assert!(validate_files(std::slice::from_ref(&png), &single_pdf).is_err());
        assert!(validate_files(std::slice::from_ref(&folder), &target(true, "")).is_err());
        assert!(validate_files(&[dir.path().join("missing.pdf")], &single_pdf).is_err());

        let multi = target(true, "");
        assert!(validate_files(&[pdf.clone(), png.clone()], &multi).is_ok());
        let too_many = vec![pdf; MAX_ATTACHMENT_FILES + 1];
        assert!(validate_files(&too_many, &multi).is_err());
    }
}
