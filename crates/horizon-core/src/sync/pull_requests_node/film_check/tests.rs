use std::fs;
use std::path::PathBuf;
use std::time::Instant;

use tempfile::TempDir;

use super::*;
use crate::stories::{PullRequestPresentFacts, StoryPullRequestState};
use crate::sync::repo_clone_node::tests::write_executable_script;

const GIF: &str = "<img src=\"https://private-user-images.githubusercontent.com/1/2-demo.gif?jwt=s\">";
const STILL: &str = "<img src=\"https://private-user-images.githubusercontent.com/1/2-shot.png?jwt=s\">";

fn row(number: u64, updated_ms: i64, has_film: MediaPresence) -> KnownPullRequest {
    KnownPullRequest {
        repository: RepositoryName::parse("Example/board.web").expect("name"),
        number,
        title: format!("Change {number}"),
        branch: String::new(),
        state: StoryPullRequestState::Open,
        created_ms: None,
        updated_ms: Some(updated_ms),
        finished_ms: None,
        present: PullRequestPresentFacts {
            has_film,
            ..PullRequestPresentFacts::default()
        },
    }
}

fn films(rows: &[KnownPullRequest]) -> Vec<(u64, MediaPresence)> {
    rows.iter().map(|row| (row.number, row.present.has_film)).collect()
}

/// A stand-in `gh` that keeps each query in `calls` and answers with `answer`.
struct Gh {
    dir: TempDir,
    program: PathBuf,
}

impl Gh {
    fn new() -> Self {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().display();
        let script = format!("#!/bin/sh\necho \"$6\" >> '{path}/calls'\ncat '{path}/answer'\n");
        let program = write_executable_script(dir.path(), "gh", &script);
        Self { dir, program }
    }

    fn answer(&self, descriptions: &[Option<&str>]) {
        let data: serde_json::Map<String, serde_json::Value> = descriptions
            .iter()
            .enumerate()
            .map(|(index, html)| {
                let repository = html.map(|html| serde_json::json!({"pullRequest": {"bodyHTML": html}}));
                (format!("p{index}"), serde_json::json!(repository))
            })
            .collect();
        let answer = serde_json::json!({"data": data}).to_string();
        fs::write(self.dir.path().join("answer"), answer).expect("answer");
    }

    fn calls(&self) -> Vec<String> {
        let calls = fs::read_to_string(self.dir.path().join("calls")).unwrap_or_default();
        calls.lines().map(str::to_owned).collect()
    }

    /// Polls until the check has nothing more to ask. Returns the last rows that it gave.
    fn settle(&self, check: &mut FilmCheck) -> Option<Vec<KnownPullRequest>> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut last = None;
        loop {
            last = check.poll(Some(&self.program)).or(last);
            if check.batch.is_none() && check.waiting.is_empty() {
                return last;
            }
            assert!(Instant::now() < deadline, "gh call did not end");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

#[test]
fn sync_film_check_asks_once_for_each_picture_that_can_move() {
    use MediaPresence::{No, Unknown, Yes};

    let gh = Gh::new();
    let mut check = FilmCheck::default();
    let rows = vec![
        row(1, 10, Unknown),
        row(2, 10, No),
        row(3, 10, Yes),
        row(4, 10, Unknown),
    ];
    assert_eq!(
        films(&check.set_list(rows.clone())),
        [(1, Unknown), (2, No), (3, Yes), (4, Unknown)]
    );

    gh.answer(&[Some(GIF), Some(STILL)]);
    let known = gh.settle(&mut check).expect("rows with answers");
    assert_eq!(films(&known), [(1, Yes), (2, No), (3, Yes), (4, No)]);
    assert_eq!(
        gh.calls(),
        [
            "query=query{p0:repository(owner:\"Example\",name:\"board.web\"){pullRequest(number:1){bodyHTML}} \
          p1:repository(owner:\"Example\",name:\"board.web\"){pullRequest(number:4){bodyHTML}}}"
        ]
    );

    // The same list has all answers. A changed pull request gets one more question.
    assert_eq!(films(&check.set_list(rows)), films(&known));
    assert!(gh.settle(&mut check).is_none());
    assert_eq!(gh.calls().len(), 1);
    let changed = check.set_list(vec![row(1, 11, Unknown), row(4, 10, Unknown)]);
    assert_eq!(films(&changed), [(1, Unknown), (4, No)]);
    gh.answer(&[Some(STILL)]);
    assert_eq!(films(&gh.settle(&mut check).expect("rows")), [(1, No), (4, No)]);
    assert_eq!(gh.calls().len(), 2);
}

#[test]
fn sync_film_check_waits_for_the_next_list_after_a_failure() {
    let gh = Gh::new();
    let mut check = FilmCheck::default();
    let unknown: Vec<_> = (1..=45).map(|number| row(number, 10, MediaPresence::Unknown)).collect();

    // Without an answer file, `gh` prints nothing. The other batches do not start.
    check.set_list(unknown.clone());
    assert!(gh.settle(&mut check).is_none());
    assert_eq!(gh.calls().len(), 1);

    // GitHub withholds the first answer of each batch.
    let descriptions: Vec<_> = (0..MAX_BATCH).map(|index| (index > 0).then_some(GIF)).collect();
    gh.answer(&descriptions);
    check.set_list(unknown.clone());
    let known = gh.settle(&mut check).expect("rows");
    let missing: Vec<_> = films(&known)
        .into_iter()
        .filter_map(|(number, has_film)| (has_film == MediaPresence::Unknown).then_some(number))
        .collect();
    assert_eq!(missing, [1, 21, 41]);
    assert_eq!(gh.calls().len(), 4);

    check.set_list(unknown);
    gh.settle(&mut check);
    assert_eq!(gh.calls().len(), 5, "only the three withheld ones are asked again");
}

#[test]
fn sync_film_check_drops_an_answer_for_an_older_description() {
    let gh = Gh::new();
    gh.answer(&[Some(GIF)]);
    let mut check = FilmCheck::default();
    check.set_list(vec![row(1, 10, MediaPresence::Unknown)]);
    assert!(check.poll(Some(&gh.program)).is_none());
    assert!(check.batch.is_some());

    check.set_list(vec![row(1, 11, MediaPresence::Unknown)]);
    let rows = gh.settle(&mut check).expect("rows");
    assert_eq!(films(&rows), [(1, MediaPresence::Yes)]);
    assert_eq!(gh.calls().len(), 2, "the first answer was for the older description");
}
