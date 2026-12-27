//! How much of the project instructions (`AGENTS.md`) an agent read when its session started.
//!
//! Codex reads the instruction files up to a limit and drops the rest without a message. Its transcript holds the
//! text that it gave to the model. This module compares that text with the files on the disk. It keeps two sizes and
//! a few section names, and never the text.

use std::fs::{File, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde_json::Value;

use super::context_use::record_time_ms;
use crate::util::truncate_chars;

/// Codex puts these names in this order, and reads one file in each folder.
const FILE_NAMES: [&str; 2] = ["AGENTS.override.md", "AGENTS.md"];
const FILE_SEPARATOR: &str = "\n\n";
const MAX_FILE_BYTES: u64 = 1024 * 1024;
const MAX_FOLDERS: usize = 32;

const RECORD_START: &str = "# AGENTS.md instructions for ";
const TEXT_START: &str = "\n\n<INSTRUCTIONS>\n";
const TEXT_END: &str = "\n</INSTRUCTIONS>";
/// Codex puts the global instructions of the person before this line.
const PROJECT_START: &str = "\n\n--- project-doc ---\n\n";
/// The record names itself in its first content item, so a longer search only costs time.
const RECORD_SEARCH_BYTES: usize = 1024;

const MAX_NAMED_SECTIONS: usize = 3;
const MAX_SECTION_CHARS: usize = 48;

/// How much of the project instructions reached the agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstructionUse {
    pub read_bytes: u64,
    pub total_bytes: u64,
    /// The first sections that the agent did not read.
    pub unread_sections: Vec<String>,
    /// The count of unread sections after those.
    pub more_unread_sections: usize,
}

impl InstructionUse {
    /// Whether the agent did not read the end of the instructions.
    #[must_use]
    pub fn is_cut(&self) -> bool {
        self.read_bytes < self.total_bytes
    }
}

pub(super) fn line_may_hold_instructions(bytes: &[u8]) -> bool {
    let start = &bytes[..bytes.len().min(RECORD_SEARCH_BYTES)];
    start
        .windows(RECORD_START.len())
        .any(|part| part == RECORD_START.as_bytes())
}

/// The project instructions that Codex gave to the model, as its transcript holds them.
pub(super) struct InstructionRecord<'a> {
    folder: &'a Path,
    text: &'a str,
    recorded_at_ms: Option<u64>,
}

impl InstructionRecord<'_> {
    /// Compares the record with the files on the disk. The result is `None` when the files give no certain answer,
    /// for example because they changed later. Call it on a worker thread only, because it reads files.
    pub(super) fn measure(&self) -> Option<InstructionUse> {
        compare(self.text, &project_files(self.folder)?, self.recorded_at_ms?)
    }
}

/// The instructions in one transcript record, or `None` for another record.
pub(super) fn instruction_record(val: &Value) -> Option<InstructionRecord<'_>> {
    let payload = val.get("payload")?;
    if payload.get("role").and_then(Value::as_str) != Some("user") {
        return None;
    }
    payload
        .get("content")?
        .as_array()?
        .iter()
        .filter_map(|item| item.get("text").and_then(Value::as_str))
        .find_map(|text| {
            let (folder, rest) = text.strip_prefix(RECORD_START)?.split_once(TEXT_START)?;
            let all = rest.trim_end().strip_suffix(TEXT_END)?;
            Some(InstructionRecord {
                folder: Path::new(folder),
                text: all.split_once(PROJECT_START).map_or(all, |(_, project)| project),
                recorded_at_ms: record_time_ms(val),
            })
        })
}

struct ProjectFiles {
    text: String,
    newest_change_ms: u64,
}

fn compare(recorded: &str, files: &ProjectFiles, recorded_at_ms: u64) -> Option<InstructionUse> {
    // A cut inside a character leaves a replacement character at the end.
    let recorded = recorded.trim_end_matches(char::REPLACEMENT_CHARACTER);
    let unread = files.text.strip_prefix(recorded)?;
    let total_bytes = u64::try_from(files.text.len()).ok()?;
    if unread.trim().is_empty() {
        return Some(InstructionUse {
            read_bytes: total_bytes,
            total_bytes,
            unread_sections: Vec::new(),
            more_unread_sections: 0,
        });
    }
    // Text that somebody added at the end after the session started looks the same as a cut.
    if recorded.is_empty() || files.newest_change_ms > recorded_at_ms {
        return None;
    }
    let mut unread_sections = sections_after(&files.text, recorded.len());
    let more_unread_sections = unread_sections.len().saturating_sub(MAX_NAMED_SECTIONS);
    unread_sections.truncate(MAX_NAMED_SECTIONS);
    Some(InstructionUse {
        read_bytes: u64::try_from(recorded.len()).ok()?,
        total_bytes,
        unread_sections,
        more_unread_sections,
    })
}

/// The main headings that start at `offset` or later. Smaller headings count only when no main heading is there.
fn sections_after(text: &str, offset: usize) -> Vec<String> {
    let mut position = 0;
    let mut in_code = false;
    let mut found: Vec<(usize, String)> = Vec::new();
    for line in text.split_inclusive('\n') {
        let start = position;
        position += line.len();
        let line = line.trim_end();
        if line.trim_start().starts_with("```") {
            in_code = !in_code;
        } else if !in_code && start >= offset {
            let level = line.bytes().take_while(|byte| *byte == b'#').count();
            if (1..=6).contains(&level)
                && let Some(name) = line[level..].strip_prefix(' ').and_then(section_name)
            {
                found.push((level, name));
            }
        }
    }
    let has_main = found.iter().any(|(level, _)| *level <= 2);
    found
        .into_iter()
        .filter(|(level, _)| !has_main || *level <= 2)
        .map(|(_, name)| name)
        .collect()
}

fn section_name(raw: &str) -> Option<String> {
    let clean: String = raw.chars().filter(|c| !c.is_control() && *c != '`').collect();
    let name = clean.trim().trim_end_matches('#').trim_end();
    (!name.is_empty()).then(|| truncate_chars(name, MAX_SECTION_CHARS).into_owned())
}

/// The instruction files from the Git root to `folder`, joined as Codex joins them.
fn project_files(folder: &Path) -> Option<ProjectFiles> {
    if !folder.is_absolute() {
        return None;
    }
    let mut folders: Vec<&Path> = Vec::new();
    let mut root_found = false;
    for ancestor in folder.ancestors().take(MAX_FOLDERS) {
        folders.push(ancestor);
        if ancestor.join(".git").exists() {
            root_found = true;
            break;
        }
    }
    if !root_found {
        folders.truncate(1);
    }
    let mut parts = Vec::new();
    let mut newest_change_ms = 0;
    for folder in folders.into_iter().rev() {
        let Some(path) = instruction_file(folder) else {
            continue;
        };
        let (text, changed_ms) = read_instruction_file(&path)?;
        newest_change_ms = newest_change_ms.max(changed_ms);
        if !text.trim().is_empty() {
            parts.push(text);
        }
    }
    (!parts.is_empty()).then(|| ProjectFiles {
        text: parts.join(FILE_SEPARATOR),
        newest_change_ms,
    })
}

fn instruction_file(folder: &Path) -> Option<PathBuf> {
    FILE_NAMES
        .iter()
        .map(|name| folder.join(name))
        .find(|path| path.is_file())
}

/// Reads one file and the time of its last change. A link is correct here: many projects link `AGENTS.md`.
fn read_instruction_file(path: &Path) -> Option<(String, u64)> {
    let file = open_without_wait(path)?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
        return None;
    }
    let changed = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    let mut text = String::new();
    file.take(MAX_FILE_BYTES).read_to_string(&mut text).ok()?;
    Some((text, u64::try_from(changed.as_millis()).ok()?))
}

fn open_without_wait(path: &Path) -> Option<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    options.open(path).ok()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::json;

    use super::*;

    const LATER: &str = "2099-01-01T00:00:00Z";
    const EARLIER: &str = "2001-01-01T00:00:00Z";

    fn record(folder: &Path, project: &str, time: &str) -> Value {
        json!({"timestamp": time, "type": "response_item", "payload": {"type": "message", "role": "user", "content": [
            {"type": "input_text", "text": format!(
                "{RECORD_START}{}{TEXT_START}# Global\n\nMy rules.{PROJECT_START}{project}{TEXT_END}", folder.display()
            )},
        ]}})
    }

    fn measure(line: &Value) -> Option<InstructionUse> {
        instruction_record(line).expect("record").measure()
    }

    fn project(text: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("fixture");
        fs::create_dir(dir.path().join(".git")).expect("root");
        fs::write(dir.path().join("AGENTS.md"), text).expect("file");
        dir
    }

    const RULES: &str = "# Rules\n\n## Build\n\nRun it.\n\n```sh\n# a comment\n```\n\n## Releases\n\n### Tags\n\n\
                         ## `Review` ##\n\n```sh\n# not a heading\n```\n\n## Cleanup\n\n## Questions\n\nAsk.\n";

    #[test]
    fn a_cut_file_gives_its_sizes_and_the_names_of_the_unread_sections() {
        let dir = project(RULES);
        let cut = RULES.find("Run it").expect("text") + 3;
        let line = record(dir.path(), &RULES[..cut], LATER);
        assert!(line_may_hold_instructions(line.to_string().as_bytes()));
        let result = measure(&line).expect("known");
        assert!(result.is_cut());
        assert_eq!(
            result,
            InstructionUse {
                read_bytes: cut as u64,
                total_bytes: RULES.len() as u64,
                unread_sections: vec!["Releases".into(), "Review".into(), "Cleanup".into()],
                more_unread_sections: 1,
            }
        );
    }

    #[test]
    fn a_cut_inside_a_character_or_a_code_block_is_still_a_cut() {
        let text = "## Mål\n\n```sh\n# one\n# two\n```\n\n### Små ting\n";
        let dir = project(text);
        let known = |recorded: &str| measure(&record(dir.path(), recorded, LATER)).expect("known");
        let result = known("## M\u{FFFD}");
        assert_eq!(
            (result.read_bytes, result.unread_sections),
            (4, vec!["Små ting".to_owned()])
        );
        let in_code = text.find("# two").expect("text");
        assert_eq!(known(&text[..in_code]).unread_sections, ["Små ting"]);
    }

    #[test]
    fn a_whole_file_is_not_cut_also_when_the_file_is_newer() {
        let dir = project(RULES);
        for recorded in [RULES, RULES.trim_end()] {
            let result = measure(&record(dir.path(), recorded, EARLIER)).expect("known");
            assert!(!result.is_cut());
            assert_eq!(result.total_bytes, RULES.len() as u64);
        }
    }

    #[test]
    fn a_file_that_changed_after_the_session_started_gives_no_answer() {
        let dir = project(RULES);
        let added_later = record(dir.path(), "# Rules\n", EARLIER);
        assert_eq!(measure(&added_later), None);
        let other_text = record(dir.path(), "# Old rules\n", LATER);
        assert_eq!(measure(&other_text), None);
        let no_time = record(dir.path(), "# Rules\n", "yesterday");
        assert_eq!(measure(&no_time), None);
        let empty = tempfile::tempdir().expect("fixture");
        assert_eq!(measure(&record(empty.path(), "# Rules\n", LATER)), None);
        let relative = record(Path::new("relative"), "# Rules\n", LATER);
        assert_eq!(measure(&relative), None);
    }

    #[test]
    fn the_files_from_the_root_to_the_folder_count_and_an_override_wins() {
        let dir = project("# Root\n");
        let nested = dir.path().join("apps/one");
        fs::create_dir_all(&nested).expect("folder");
        fs::write(nested.join("AGENTS.md"), "# Not used\n").expect("file");
        fs::write(nested.join("AGENTS.override.md"), "# One\n\n## Deep\n").expect("file");
        let result = measure(&record(&nested, "# Root\n\n\n# On", LATER)).expect("known");
        assert_eq!(result.unread_sections, ["Deep"]);
        assert_eq!(result.total_bytes, "# Root\n\n\n# One\n\n## Deep\n".len() as u64);

        fs::remove_dir(dir.path().join(".git")).expect("no root");
        assert_eq!(measure(&record(&nested, "# Root\n", LATER)), None);
    }

    #[test]
    fn a_large_file_or_a_pipe_gives_no_answer() {
        let dir = project(&"x".repeat(usize::try_from(MAX_FILE_BYTES).expect("size") + 1));
        assert_eq!(measure(&record(dir.path(), "xxx", LATER)), None);
        let path = dir.path().join("AGENTS.md");
        fs::remove_file(&path).expect("remove");
        let status = std::process::Command::new("mkfifo")
            .arg(&path)
            .status()
            .expect("mkfifo");
        assert!(status.success());
        assert!(
            open_without_wait(&path).is_some(),
            "the open does not wait for a writer"
        );
        assert_eq!(read_instruction_file(&path), None);
    }

    #[test]
    fn the_scan_uses_the_newest_record_and_a_record_above_the_line_limit_removes_the_result() {
        use std::io::Write as _;

        use crate::agent_work::MAX_JSONL_LINE_BYTES;
        use crate::agent_work::repository::{JsonlGitScanState, scan_jsonl_git_facts};

        let dir = project(RULES);
        let path = dir.path().join("rollout.jsonl");
        let mut file = File::create(&path).expect("transcript");
        let mut state = JsonlGitScanState::default();
        let mut scan = |line: &Value| {
            writeln!(file, "{line}").expect("record");
            scan_jsonl_git_facts(&path, &mut state).expect("facts").instructions
        };
        let cut = scan(&record(dir.path(), "# Rules\n", LATER));
        assert!(cut.is_some_and(|result| result.is_cut()));
        let whole = scan(&record(dir.path(), RULES, LATER));
        assert!(whole.is_some_and(|result| !result.is_cut()));
        let other = scan(&json!({"type": "event_msg", "payload": {"type": "agent_message"}}));
        assert!(other.is_some());
        assert_eq!(
            scan(&record(dir.path(), &"x".repeat(MAX_JSONL_LINE_BYTES), LATER)),
            None
        );
    }

    #[test]
    fn other_records_are_not_instruction_records() {
        for val in [
            json!({"type": "event_msg", "payload": {"type": "token_count"}}),
            json!({"payload": {"role": "assistant", "content": [{"text": format!("{RECORD_START}/a{TEXT_START}x{TEXT_END}")}]}}),
            json!({"payload": {"role": "user", "content": [{"text": format!("What is {RECORD_START}/a{TEXT_START}x{TEXT_END}")}]}}),
            json!({"payload": {"role": "user", "content": [{"text": format!("{RECORD_START}/a and no end")}]}}),
        ] {
            assert!(instruction_record(&val).is_none());
        }
    }
}
