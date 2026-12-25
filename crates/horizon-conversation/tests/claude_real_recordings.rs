//! Differential guard over every snapshot of the real Claude Code sessions in
//! `fixtures/claude-real/`: the reader must never show a person turn that the
//! reader of `main` does not show for the same snapshot.
//!
//! `fixtures/claude-real/README.md` describes the corpus and its baseline.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use horizon_conversation::AgentKind;
use horizon_conversation::reader::{RawBlockContent, TerminalLines, read};
use serde::Deserialize;

/// Snapshots in the corpus.
const RECORDINGS: usize = 433;
/// Snapshots with fewer person turns than `main`, and with the same number.
const FEWER_THAN_MAIN: usize = 326;
const EQUAL_TO_MAIN: usize = 107;
/// Person turns over all snapshots that are not a prompt that the person
/// sent, for this reader and for `main`. Each one is also a turn of `main`.
const NON_PROMPT_TURNS: usize = 259;
const NON_PROMPT_TURNS_ON_MAIN: usize = 1003;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Corpus {
    prompts: Vec<String>,
    person_texts: Vec<String>,
    recordings: Vec<Recording>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Recording {
    name: String,
    rows: String,
    main_person: Vec<usize>,
}

fn corpus_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("claude-real")
}

/// Expand `"0-44 7 45-60"` into the row indexes that it names.
fn expand_rows(rows: &str) -> Vec<usize> {
    let mut out = Vec::new();
    for part in rows.split(' ').filter(|part| !part.is_empty()) {
        let (first, last) = part.split_once('-').unwrap_or((part, part));
        let first: usize = first.parse().expect("row index");
        let last: usize = last.parse().expect("row index");
        out.extend(first..=last);
    }
    out
}

fn person_turns(lines: &[&str]) -> Vec<String> {
    let input = TerminalLines::from_raw_lines(0, lines.iter().map(|line| line.replace("\\x1b", "\x1b")));
    read(AgentKind::Claude, &input)
        .blocks
        .into_iter()
        .filter_map(|block| match block.content {
            RawBlockContent::Person { paragraphs } => Some(
                paragraphs
                    .iter()
                    .map(|paragraph| paragraph.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            _ => None,
        })
        .collect()
}

/// This check examines who speaks. `wrapped_continuation` examines the line
/// breaks inside a turn, thus a break equals a space here.
fn on_one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The baseline reader put the open `/config` menu into the person turn of its
/// echo. This reader shows the menu as an agent menu, thus only the echo stays.
fn without_config_menu(text: &str) -> &str {
    if text.starts_with("/config Settings Status Config ") {
        "/config"
    } else {
        text
    }
}

fn is_sent_prompt(prompts: &[String], text: &str) -> bool {
    let is_reply_prompt = text.strip_prefix("Reply with only: ").is_some_and(|token| {
        !token.is_empty()
            && token
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
    });
    is_reply_prompt || prompts.iter().any(|prompt| on_one_line(prompt) == text)
}

#[test]
fn every_real_recording_shows_only_person_turns_that_main_shows() {
    let dir = corpus_dir();
    let lines_text = fs::read_to_string(dir.join("lines.txt")).expect("read lines.txt");
    let mut unique_lines: Vec<&str> = lines_text.split('\n').collect();
    assert_eq!(unique_lines.pop(), Some(""), "lines.txt must end with a newline");
    let corpus: Corpus =
        serde_json::from_str(&fs::read_to_string(dir.join("recordings.json")).expect("read recordings.json"))
            .expect("recordings.json must be valid JSON");
    assert_eq!(corpus.recordings.len(), RECORDINGS);

    let mut fewer = 0usize;
    let mut equal = 0usize;
    let mut non_prompt = 0usize;
    let mut non_prompt_on_main = 0usize;
    let mut failures: Vec<String> = Vec::new();

    for recording in &corpus.recordings {
        let lines: Vec<&str> = expand_rows(&recording.rows)
            .into_iter()
            .map(|row| unique_lines[row])
            .collect();
        let actual: Vec<String> = person_turns(&lines).iter().map(|text| on_one_line(text)).collect();
        let main: Vec<String> = recording
            .main_person
            .iter()
            .map(|&text| on_one_line(&corpus.person_texts[text]))
            .collect();

        let mut budget: BTreeMap<&str, usize> = BTreeMap::new();
        for text in &main {
            *budget.entry(without_config_menu(text)).or_default() += 1;
        }
        for text in &actual {
            match budget.get_mut(text.as_str()) {
                Some(left) if *left > 0 => *left -= 1,
                _ => failures.push(format!(
                    "{}: person turn that main does not show: {text:?}",
                    recording.name
                )),
            }
        }

        match actual.len().cmp(&main.len()) {
            std::cmp::Ordering::Less => fewer += 1,
            std::cmp::Ordering::Equal => equal += 1,
            std::cmp::Ordering::Greater => failures.push(format!(
                "{}: {} person turns, main shows {}",
                recording.name,
                actual.len(),
                main.len()
            )),
        }
        non_prompt += actual
            .iter()
            .filter(|text| !is_sent_prompt(&corpus.prompts, text))
            .count();
        non_prompt_on_main += main
            .iter()
            .filter(|text| !is_sent_prompt(&corpus.prompts, text))
            .count();
    }

    assert!(
        failures.is_empty(),
        "worse than main on {} point(s):\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert_eq!(
        (fewer, equal, non_prompt, non_prompt_on_main),
        (
            FEWER_THAN_MAIN,
            EQUAL_TO_MAIN,
            NON_PROMPT_TURNS,
            NON_PROMPT_TURNS_ON_MAIN
        ),
        "the pinned totals changed: examine the difference, then update the constants"
    );
}
