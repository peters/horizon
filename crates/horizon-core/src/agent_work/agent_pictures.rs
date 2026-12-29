//! Reads which pictures the agent sent to the person, from the session log of Claude Code.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use horizon_conversation::{EmbedKind, embed_kind_for_path};
use serde_json::Value;

const SEND_TOOL: &str = "SendUserFile";
/// The newest pictures of one session that a scan keeps in memory.
const MAX_AGENT_PICTURES: usize = 256;

/// One picture in one call of the send tool.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentSentPicture {
    /// The ID of the call. The same path in a later call can have new contents.
    pub call: String,
    /// The absolute path of the picture at the time of the call.
    pub path: PathBuf,
}

/// The pictures that the scan of one session log found, with the newest last.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct AgentPictureLog {
    sent: Arc<Vec<AgentSentPicture>>,
}

/// Whether a line can hold a call of the send tool.
pub(super) fn line_may_send_files(bytes: &[u8]) -> bool {
    bytes
        .windows(SEND_TOOL.len())
        .any(|window| window == SEND_TOOL.as_bytes())
}

impl AgentPictureLog {
    pub(super) fn pictures(&self) -> Arc<Vec<AgentSentPicture>> {
        Arc::clone(&self.sent)
    }

    pub(super) fn apply(&mut self, record: &Value) {
        if record.get("type").and_then(Value::as_str) != Some("assistant") {
            return;
        }
        let cwd = record.get("cwd").and_then(Value::as_str).map(Path::new);
        let blocks = record.pointer("/message/content").and_then(Value::as_array);
        for block in blocks.into_iter().flatten() {
            let text = |field: &str| block.get(field).and_then(Value::as_str);
            if text("type") != Some("tool_use") || text("name") != Some(SEND_TOOL) {
                continue;
            }
            let (Some(call), Some(files)) = (text("id"), block.pointer("/input/files").and_then(Value::as_array))
            else {
                continue;
            };
            for path in files.iter().filter_map(|file| picture_path(file.as_str()?, cwd)) {
                self.push(AgentSentPicture {
                    call: call.to_owned(),
                    path,
                });
            }
        }
    }

    /// The scan can read the last line of a log two times.
    fn push(&mut self, picture: AgentSentPicture) {
        if self.sent.contains(&picture) {
            return;
        }
        let sent = Arc::make_mut(&mut self.sent);
        if sent.len() >= MAX_AGENT_PICTURES {
            sent.remove(0);
        }
        sent.push(picture);
    }
}

fn picture_path(file: &str, cwd: Option<&Path>) -> Option<PathBuf> {
    if embed_kind_for_path(file) != EmbedKind::Image {
        return None;
    }
    let path = match cwd {
        Some(cwd) => cwd.join(file),
        None => PathBuf::from(file),
    };
    let plain = path.is_absolute() && !path.components().any(|part| part == Component::ParentDir);
    plain.then_some(path)
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use serde_json::json;
    use tempfile::NamedTempFile;

    use super::super::repository::{JsonlGitScanState, scan_jsonl_session_facts};
    use super::*;

    fn call(id: &str, name: &str, files: &[&str]) -> Value {
        json!({"type": "assistant", "isSidechain": false, "cwd": "/home/demo/tide-pool",
            "message": {"role": "assistant", "content": [
                {"type": "text", "text": "Here are the pictures."},
                {"type": "tool_use", "id": id, "name": name, "input": {"files": files}}]}})
    }

    fn paths(log: &[AgentSentPicture]) -> Vec<&str> {
        log.iter().filter_map(|picture| picture.path.to_str()).collect()
    }

    #[test]
    fn a_scan_of_a_growing_log_finds_each_sent_picture_one_time() {
        let mut file = NamedTempFile::new().expect("log");
        let mut state = JsonlGitScanState::default();
        let mut add = |record: &Value, end: &str| {
            write!(file, "{record}{end}").expect("write");
            file.flush().expect("flush");
            let scan = scan_jsonl_session_facts(file.path(), &mut state).expect("scan");
            scan.agent_pictures
        };
        // The scan reads a last line without its line end now, and again when the log grows.
        let first = add(
            &call("t1", SEND_TOOL, &["/tmp/demo/a.png", "out/b.JPG", "notes.txt"]),
            "",
        );
        assert_eq!(paths(&first), ["/tmp/demo/a.png", "/home/demo/tide-pool/out/b.JPG"]);
        let same = add(&json!({"type": "system"}), "\n");
        assert_eq!(same, first);
        let again = add(&call("t2", SEND_TOOL, &["/tmp/demo/a.png"]), "\n");
        assert_eq!(paths(&again).len(), 3, "a later call can have new contents");
    }

    #[test]
    fn other_records_and_unsafe_paths_give_no_picture() {
        let mut log = AgentPictureLog::default();
        log.apply(&call("t1", "Read", &["/tmp/demo/a.png"]));
        log.apply(&call("t2", SEND_TOOL, &["../a.png", "/tmp/../a.png"]));
        let mut person = call("t3", SEND_TOOL, &["/tmp/demo/a.png"]);
        person["type"] = json!("user");
        log.apply(&person);
        let mut without_folder = call("t4", SEND_TOOL, &["a.png"]);
        without_folder["cwd"] = Value::Null;
        log.apply(&without_folder);
        assert!(log.pictures().is_empty());
    }

    #[test]
    fn the_log_keeps_only_the_newest_pictures() {
        let mut log = AgentPictureLog::default();
        for index in 0..=MAX_AGENT_PICTURES {
            log.apply(&call(&format!("t{index}"), SEND_TOOL, &[&format!("/tmp/{index}.png")]));
        }
        let sent = log.pictures();
        assert_eq!(sent.len(), MAX_AGENT_PICTURES);
        assert_eq!(sent[0].path, Path::new("/tmp/1.png"));
    }
}
