//! Home-side `story-films-v1` service serving bounded MP4 and animated GIF
//! chunks from `<horizon home>/story-films/`.
//!
//! Only a device request for a home-issued `film_key` starts a background
//! download or local `show:` file read. At most [`MAX_FILM_JOBS`] jobs run at
//! one time with a 60-second timeout. Signed GitHub URLs and local file paths
//! stay inside the worker and never appear in logs, replies, or error strings.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    MAX_STORY_FILM_CHUNK_BYTES, StoryFilmFace, StoryFilmReply, StoryFilmRequest, StoryFilmStatus,
    story_film_error_reply,
};

use self::job::{FetchOutcome, FetchedFilm, FilmJob, FilmJobStart};
use super::pull_requests_node::description::GITHUB_MEDIA_ORIGIN;
use crate::stories::{FilmMetadata, StoryFeedState, StoryFilmCache, StoryFilmSource, StorySnapshot, format_sha256_hex};

mod job;

/// Maximum concurrent film downloads or local inspections on a home.
pub(crate) const MAX_FILM_JOBS: usize = 2;

/// Cooldown before retrying a failed film lookup for the same source.
const FAILED_COOLDOWN: Duration = Duration::from_mins(1);

/// How long the home serves its copy of a local file before it reads the file again.
const SHOW_FILE_FRESH: Duration = Duration::from_mins(1);

/// A job ends long before this time. A temporary file of this age is from a home that stopped.
const ABANDONED_TEMP_AGE: Duration = Duration::from_mins(10);

/// The last time that the home compared its film with the source.
#[derive(Clone, Copy)]
struct Check {
    /// The update time of the pull request, when the source is a pull request.
    version: Option<u64>,
    at: Instant,
    failed: bool,
}

struct ReadyFilm {
    sha256: [u8; 32],
    sha256_hex: String,
    metadata: FilmMetadata,
    media: Option<String>,
    check: Check,
}

impl ReadyFilm {
    fn needs_check(&self, source: &StoryFilmSource, version: Option<u64>, now: Instant) -> bool {
        let age = now.saturating_duration_since(self.check.at);
        if self.check.failed {
            return age >= FAILED_COOLDOWN;
        }
        match source {
            StoryFilmSource::PullRequest { .. } => version.is_some() && version != self.check.version,
            StoryFilmSource::ShowFile { .. } => age >= SHOW_FILE_FRESH,
        }
    }
}

enum FilmEntry {
    Ready(ReadyFilm),
    Failed { status: StoryFilmStatus, at: Instant },
}

/// Lookup key pairing a primary film source with its optional pull-request fallback.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct FilmEntryKey {
    pub(super) source: StoryFilmSource,
    pub(super) fallback: Option<StoryFilmSource>,
}

/// Home-side service answering [`StoryFilmRequest`] without blocking the UI thread.
#[derive(Default)]
pub(crate) struct StoryFilmsNodeService {
    gh_program: Option<PathBuf>,
    allowed_origins: Vec<String>,
    cache: Option<StoryFilmCache>,
    entries: HashMap<FilmEntryKey, FilmEntry>,
    jobs: Vec<FilmJob>,
}

impl StoryFilmsNodeService {
    /// Creates a service storing cached films under `<horizon_root>/story-films/`.
    #[must_use]
    pub(crate) fn new(gh_program: Option<PathBuf>, horizon_root: Option<&Path>) -> Self {
        Self::with_cache_and_origins(
            gh_program,
            horizon_root.map(StoryFilmCache::under_horizon_root),
            vec![GITHUB_MEDIA_ORIGIN.to_owned()],
        )
    }

    /// Creates a service with explicit cache and allowed origins (for tests).
    #[must_use]
    pub(crate) fn with_cache_and_origins(
        gh_program: Option<PathBuf>,
        cache: Option<StoryFilmCache>,
        allowed_origins: Vec<String>,
    ) -> Self {
        Self {
            gh_program,
            allowed_origins,
            cache,
            entries: HashMap::new(),
            jobs: Vec::new(),
        }
    }

    /// Whether any background film download or inspection job is currently running.
    #[must_use]
    pub(crate) fn has_active_jobs(&self) -> bool {
        !self.jobs.is_empty()
    }

    /// Drains finished background jobs into the cache and in-memory index.
    pub(crate) fn poll(&mut self, now: Instant) {
        let Some(cache) = self.cache.as_mut() else {
            self.jobs.clear();
            return;
        };
        let entries = &mut self.entries;
        self.jobs.retain(|job| {
            let Some(outcome) = job.try_finish() else {
                return true;
            };
            finish(cache, entries, job, outcome, now);
            false
        });
    }

    /// Answers one [`StoryFilmRequest`] using the current [`StoryFeedState`].
    pub(crate) fn handle(
        &mut self,
        req: StoryFilmRequest,
        feed_state: &StoryFeedState,
        now: Instant,
    ) -> StoryFilmReply {
        self.poll(now);
        let reply = match self.source_for(&req, feed_state) {
            Ok((key, version)) => self.serve_source(req, &key, version, now),
            Err(status) => story_film_error_reply(req.node_id, req.request_id, status),
        };
        tracing::debug!(
            op = "story_film",
            status = ?reply.status(),
            offset = reply.offset,
            bytes = reply.data.len(),
            total_bytes = reply.total_bytes,
            "answered story film request"
        );
        reply
    }

    /// The source that the home gave this key to, its optional fallback, and the
    /// version of that source that the home knows.
    fn source_for(
        &self,
        req: &StoryFilmRequest,
        feed_state: &StoryFeedState,
    ) -> Result<(FilmEntryKey, Option<u64>), StoryFilmStatus> {
        if self.cache.is_none() {
            return Err(StoryFilmStatus::Unavailable);
        }
        // No film source currently exposes separate closed/open faces.
        if req.face() != StoryFilmFace::Unspecified {
            return Err(StoryFilmStatus::NotFound);
        }
        match feed_state {
            StoryFeedState::Off => Err(StoryFilmStatus::Unavailable),
            StoryFeedState::Loading => Err(StoryFilmStatus::Loading),
            StoryFeedState::Ready(snapshot) => {
                let source = snapshot
                    .film_sources
                    .get(&req.film_key)
                    .ok_or(StoryFilmStatus::NotFound)?
                    .clone();
                let fallback = snapshot.film_fallbacks.get(&req.film_key).cloned();
                let version =
                    version_of(snapshot, &source).or_else(|| fallback.as_ref().and_then(|fb| version_of(snapshot, fb)));
                Ok((FilmEntryKey { source, fallback }, version))
            }
        }
    }

    fn serve_source(
        &mut self,
        req: StoryFilmRequest,
        key: &FilmEntryKey,
        version: Option<u64>,
        now: Instant,
    ) -> StoryFilmReply {
        match self.entries.get(key) {
            Some(FilmEntry::Failed { status, at }) if now.saturating_duration_since(*at) < FAILED_COOLDOWN => {
                return story_film_error_reply(req.node_id, req.request_id, *status);
            }
            // The first part of a film waits for the check. The other parts belong to a film that a device reads now.
            Some(FilmEntry::Ready(ready)) if req.offset > 0 || !ready.needs_check(&key.source, version, now) => {
                if let Some(reply) = self.cache.as_mut().and_then(|cache| read_part(cache, ready, &req)) {
                    return reply;
                }
                self.entries.remove(key);
            }
            Some(_) | None => {}
        }
        self.start_job(key, version);
        story_film_error_reply(req.node_id, req.request_id, StoryFilmStatus::Loading)
    }

    fn start_job(&mut self, key: &FilmEntryKey, version: Option<u64>) {
        let Some(cache) = &self.cache else {
            return;
        };
        if self.jobs.len() >= MAX_FILM_JOBS || self.jobs.iter().any(|job| job.key == *key) {
            return;
        }
        if self.jobs.is_empty() {
            cache.remove_abandoned_temp_files(ABANDONED_TEMP_AGE);
        }
        let kept_media = match self.entries.get(key) {
            Some(FilmEntry::Ready(ready)) => ready.media.clone(),
            Some(FilmEntry::Failed { .. }) | None => None,
        };
        self.jobs.push(FilmJob::spawn(FilmJobStart {
            gh_program: self.gh_program.clone(),
            key: key.clone(),
            version,
            kept_media,
            cache_root: cache.root().to_path_buf(),
            allowed_origins: self.allowed_origins.clone(),
        }));
    }
}

fn version_of(snapshot: &StorySnapshot, source: &StoryFilmSource) -> Option<u64> {
    match source {
        StoryFilmSource::PullRequest { repository, number } => snapshot
            .story_prs
            .get(&(repository.to_ascii_lowercase(), *number))
            .map(|meta| meta.updated_ms),
        StoryFilmSource::ShowFile { .. } => None,
    }
}

/// Keeps the result of a job. An earlier film stays when the home cannot get a new one.
fn finish(
    cache: &mut StoryFilmCache,
    entries: &mut HashMap<FilmEntryKey, FilmEntry>,
    job: &FilmJob,
    outcome: Result<FetchOutcome, StoryFilmStatus>,
    now: Instant,
) {
    let mut check = Check {
        version: job.version,
        at: now,
        failed: false,
    };
    let status = match outcome {
        Ok(FetchOutcome::Fetched(film)) => match keep(cache, film, check) {
            Ok(ready) => {
                entries.insert(job.key.clone(), FilmEntry::Ready(ready));
                return;
            }
            Err(status) => Some(status),
        },
        Ok(FetchOutcome::Unchanged) => None,
        Err(status) => Some(status),
    };
    check.failed = status.is_some();
    if let Some(FilmEntry::Ready(ready)) = entries.get_mut(&job.key) {
        ready.check = check;
    } else if let Some(status) = status {
        entries.insert(job.key.clone(), FilmEntry::Failed { status, at: now });
    }
}

fn keep(cache: &mut StoryFilmCache, film: FetchedFilm, check: Check) -> Result<ReadyFilm, StoryFilmStatus> {
    let sha256_hex = format_sha256_hex(&film.sha256);
    if let Err(error) = cache.commit_temp_file(film.file.path(), &sha256_hex) {
        tracing::warn!(op = "story_film", %error, "could not store story film in cache");
        return Err(StoryFilmStatus::Unavailable);
    }
    Ok(ReadyFilm {
        sha256: film.sha256,
        sha256_hex,
        metadata: film.metadata,
        media: film.media,
        check,
    })
}

/// Returns `None` when the kept file is gone, for example after a person deleted the cache folder.
fn read_part(cache: &mut StoryFilmCache, ready: &ReadyFilm, req: &StoryFilmRequest) -> Option<StoryFilmReply> {
    let refuse = |status| Some(story_film_error_reply(req.node_id.clone(), req.request_id, status));
    if !req.known_sha256.is_empty() && req.known_sha256 != ready.sha256 {
        return refuse(StoryFilmStatus::Changed);
    }
    if req.offset >= ready.metadata.total_bytes {
        return refuse(StoryFilmStatus::NotFound);
    }
    match cache.read_chunk(&ready.sha256_hex, req.offset, MAX_STORY_FILM_CHUNK_BYTES) {
        Ok(Some((data, total_bytes))) if total_bytes == ready.metadata.total_bytes && !data.is_empty() => {
            Some(StoryFilmReply {
                node_id: req.node_id.clone(),
                request_id: req.request_id,
                status: StoryFilmStatus::Ok as i32,
                total_bytes,
                offset: req.offset,
                data,
                sha256: ready.sha256.to_vec(),
                mime: ready.metadata.kind.mime().to_owned(),
                width: ready.metadata.width,
                height: ready.metadata.height,
                duration_ms: ready.metadata.duration_ms,
            })
        }
        Ok(_) => None,
        Err(error) => {
            tracing::warn!(op = "story_film", %error, "could not read a story film from the cache");
            refuse(StoryFilmStatus::Unavailable)
        }
    }
}

#[cfg(test)]
mod tests;
