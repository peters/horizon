//! Validation tests for the recorded terminal fixture files.

use std::fs;
use std::path::PathBuf;

const MAX_FIXTURE_LINE_BYTES: usize = 4_096;
const EXPECTED_FIXTURE_COUNT: usize = 107;

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("terminal")
}

#[test]
fn terminal_fixtures_are_non_empty_utf8_with_bounded_lines() {
    let dir = fixture_dir();
    let entries = fs::read_dir(&dir).expect("fixture directory should be readable");

    let mut files: Vec<PathBuf> = entries
        .map(|entry| entry.expect("directory entry should be readable").path())
        .filter(|path| path.is_file())
        .collect();
    files.sort();

    assert_eq!(
        files.len(),
        EXPECTED_FIXTURE_COUNT,
        "expected {EXPECTED_FIXTURE_COUNT} terminal fixture files in {}",
        dir.display()
    );

    for path in files {
        let content = fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("fixture {} must be readable UTF-8: {err}", path.display()));
        assert!(!content.is_empty(), "fixture {} must not be empty", path.display());
        for (index, line) in content.lines().enumerate() {
            assert!(
                line.len() <= MAX_FIXTURE_LINE_BYTES,
                "fixture {} line {} is {} bytes, exceeding limit of {MAX_FIXTURE_LINE_BYTES}",
                path.display(),
                index + 1,
                line.len()
            );
        }
    }
}
