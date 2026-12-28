//! Learns which listed pull requests have a film in their description, after the list.
//!
//! The raw markdown does not say if an uploaded picture moves: only the rendered description has the file name.
//! GitHub needs several seconds more to render each description of a full list. The home thus sends the list first,
//! and then asks for the rendered descriptions of the pull requests with an uploaded picture, a few at a time.

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::TryRecvError;
use std::time::Duration;

use super::GH_MAX_OUTPUT_BYTES;
use super::description::{GITHUB_MEDIA_ORIGIN, film_addresses};
use crate::agent_work::RepositoryName;
use crate::repo_clone::{DEFAULT_GITHUB_HOST, GhCall, GhClient, GhError, classify_call_failure, spawn_gh_call};
use crate::stories::{KnownPullRequest, MediaPresence};

/// GitHub renders this many descriptions in approximately one second.
const MAX_BATCH: usize = 20;

const BATCH_TIMEOUT: Duration = Duration::from_secs(20);

type Key = (RepositoryName, u64);

/// One question, and the update time of the pull request that the answer is correct for.
struct Question {
    key: Key,
    updated_ms: Option<i64>,
}

struct Batch {
    questions: Vec<Question>,
    call: GhCall<Vec<MediaPresence>>,
}

#[derive(Default)]
pub(super) struct FilmCheck {
    rows: Vec<KnownPullRequest>,
    answers: HashMap<Key, (Option<i64>, MediaPresence)>,
    waiting: VecDeque<Question>,
    batch: Option<Batch>,
}

impl FilmCheck {
    /// Takes the rows of a new list. Returns them with each earlier answer that is still correct.
    pub(super) fn set_list(&mut self, mut rows: Vec<KnownPullRequest>) -> Vec<KnownPullRequest> {
        let mut earlier = std::mem::take(&mut self.answers);
        self.waiting.clear();
        for row in rows
            .iter_mut()
            .filter(|row| row.present.has_film == MediaPresence::Unknown)
        {
            let key = key_of(row);
            if let Some((updated_ms, has_film)) = earlier.remove(&key)
                && updated_ms == row.updated_ms
            {
                row.present.has_film = has_film;
                self.answers.insert(key, (updated_ms, has_film));
            } else if !self.is_asking(&key, row.updated_ms) {
                self.waiting.push_back(Question {
                    key,
                    updated_ms: row.updated_ms,
                });
            }
        }
        self.rows.clone_from(&rows);
        rows
    }

    /// Takes a finished batch and starts the next one. Returns all rows when the batch gave an answer.
    pub(super) fn poll(&mut self, gh_program: Option<&Path>) -> Option<Vec<KnownPullRequest>> {
        let mut changed = false;
        if let Some(batch) = self.batch.take() {
            match batch.call.try_recv() {
                Err(TryRecvError::Empty) => {
                    self.batch = Some(batch);
                    return None;
                }
                Ok(Ok(found)) => changed = self.keep(batch.questions, &found),
                Ok(Err(error)) => {
                    tracing::warn!(%error, "could not look for films in pull requests");
                    self.waiting.clear();
                }
                Err(TryRecvError::Disconnected) => self.waiting.clear(),
            }
        }
        self.start_next(gh_program);
        changed.then(|| self.rows.clone())
    }

    fn is_asking(&self, key: &Key, updated_ms: Option<i64>) -> bool {
        self.batch.as_ref().is_some_and(|batch| {
            batch
                .questions
                .iter()
                .any(|question| question.key == *key && question.updated_ms == updated_ms)
        })
    }

    /// Keeps the answers for rows that did not change after the question.
    fn keep(&mut self, questions: Vec<Question>, found: &[MediaPresence]) -> bool {
        let mut changed = false;
        for (Question { key, updated_ms }, &has_film) in questions.into_iter().zip(found) {
            let row = self
                .rows
                .iter_mut()
                .find(|row| row.number == key.1 && row.repository == key.0 && row.updated_ms == updated_ms);
            if has_film != MediaPresence::Unknown
                && let Some(row) = row
            {
                row.present.has_film = has_film;
                self.answers.insert(key, (updated_ms, has_film));
                changed = true;
            }
        }
        changed
    }

    fn start_next(&mut self, gh_program: Option<&Path>) {
        if self.waiting.is_empty() {
            return;
        }
        let count = self.waiting.len().min(MAX_BATCH);
        let questions: Vec<Question> = self.waiting.drain(..count).collect();
        let query = query_for(&questions);
        let client = gh_program.map(|program| GhClient::with_program(program.to_path_buf()));
        let call = spawn_gh_call(client, move |client, cancel| fetch_batch(client, cancel, &query, count));
        self.batch = Some(Batch { questions, call });
    }
}

fn key_of(row: &KnownPullRequest) -> Key {
    (row.repository.clone(), row.number)
}

/// [`RepositoryName`] permits letters, digits, `.`, `_` and `-` only, so a name cannot end its string.
fn query_for(questions: &[Question]) -> String {
    let parts = questions.iter().enumerate().map(|(index, question)| {
        let (repository, number) = &question.key;
        format!(
            "p{index}:repository(owner:\"{}\",name:\"{}\"){{pullRequest(number:{number}){{bodyHTML}}}}",
            repository.owner(),
            repository.name(),
        )
    });
    format!("query=query{{{}}}", parts.collect::<Vec<_>>().join(" "))
}

fn fetch_batch(
    client: &GhClient,
    cancel: &AtomicBool,
    query: &str,
    count: usize,
) -> Result<Vec<MediaPresence>, GhError> {
    let client = client
        .clone()
        .with_timeout(BATCH_TIMEOUT)
        .with_max_output_bytes(GH_MAX_OUTPUT_BYTES);
    let output = client.run(
        &["api", "graphql", "--hostname", DEFAULT_GITHUB_HOST, "-f", query],
        cancel,
    )?;
    // `gh` prints the other answers also when it exits with a failure because GitHub withheld one.
    match serde_json::from_slice::<serde_json::Value>(&output.stdout) {
        Ok(response) if response.get("data").is_some_and(serde_json::Value::is_object) => {
            Ok((0..count).map(|index| presence_of(&response, index)).collect())
        }
        _ if output.status.success() => Err(GhError::InvalidJson),
        _ => Err(classify_call_failure(&output)),
    }
}

/// A withheld answer stays unknown, and the home asks again after the next list.
fn presence_of(response: &serde_json::Value, index: usize) -> MediaPresence {
    response
        .pointer(&format!("/data/p{index}/pullRequest/bodyHTML"))
        .and_then(serde_json::Value::as_str)
        .map_or(MediaPresence::Unknown, |html| {
            MediaPresence::from_known_bool(!film_addresses(html, &[GITHUB_MEDIA_ORIGIN]).is_empty())
        })
}

#[cfg(test)]
mod tests;
