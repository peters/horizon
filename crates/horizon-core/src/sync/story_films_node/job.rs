//! One background fetch of a story film. Signed addresses and local paths stay in this module.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use horizon_sync_protocol::StoryFilmStatus;

use super::FilmEntryKey;
use crate::repo_clone::GhClient;
use crate::stories::{
    FilmInspectError, FilmMetadata, ShowFileError, ShowFileInspectError, StoryFilmCache, StoryFilmSource,
    copy_show_film, current_user_uid,
};
use crate::sync::pull_requests_node::description::{
    DescriptionDownloadError, FilmDownloadError, PullRequestId, download_film_to_file, fetch_rendered_description,
    film_addresses, media_path,
};

/// End-to-end timeout for fetching and downloading one film.
const FILM_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60);

/// Timeout for the GraphQL `bodyHTML` lookup of one pull request.
const FILM_GH_TIMEOUT: Duration = Duration::from_secs(15);

/// A complete file in the cache folder that has no final name yet. It goes away when nobody takes it.
pub(super) struct TempFilm(PathBuf);

impl TempFilm {
    pub(super) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempFilm {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

pub(super) struct FetchedFilm {
    pub(super) file: TempFilm,
    pub(super) metadata: FilmMetadata,
    pub(super) sha256: [u8; 32],
    /// The uploaded file on GitHub that the bytes come from.
    pub(super) media: Option<String>,
}

pub(super) enum FetchOutcome {
    Fetched(FetchedFilm),
    /// The description still has the film that the home keeps.
    Unchanged,
}

/// What a job needs, and what the home knows about the film already.
pub(super) struct FilmJobStart {
    pub(super) gh_program: Option<PathBuf>,
    pub(super) key: FilmEntryKey,
    pub(super) version: Option<u64>,
    pub(super) kept_media: Option<String>,
    pub(super) cache_root: PathBuf,
    pub(super) allowed_origins: Vec<String>,
}

pub(super) struct FilmJob {
    pub(super) key: FilmEntryKey,
    pub(super) version: Option<u64>,
    rx: Receiver<Result<FetchOutcome, StoryFilmStatus>>,
    cancel: Arc<AtomicBool>,
}

impl Drop for FilmJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

impl FilmJob {
    pub(super) fn spawn(start: FilmJobStart) -> Self {
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let (key, version) = (start.key.clone(), start.version);
        std::thread::spawn(move || {
            let _ = tx.send(fetch(&start, &worker_cancel));
        });
        Self {
            key,
            version,
            rx,
            cancel,
        }
    }

    pub(super) fn try_finish(&self) -> Option<Result<FetchOutcome, StoryFilmStatus>> {
        match self.rx.try_recv() {
            Ok(outcome) => Some(outcome),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(StoryFilmStatus::Unavailable)),
        }
    }
}

fn fetch(start: &FilmJobStart, cancel: &AtomicBool) -> Result<FetchOutcome, StoryFilmStatus> {
    match &start.key.source {
        StoryFilmSource::PullRequest { repository, number } => {
            let id = PullRequestId {
                repository: repository.clone(),
                number: *number,
            };
            fetch_from_pull_request(start, &id, cancel)
        }
        StoryFilmSource::ShowFile { session_folder, path } => {
            let (file, mut dest) = begin(&start.cache_root)?;
            match copy_show_film(session_folder, path, current_user_uid(), &mut dest) {
                Ok((metadata, sha256)) => Ok(FetchOutcome::Fetched(FetchedFilm {
                    file,
                    metadata,
                    sha256,
                    media: None,
                })),
                Err(error) => {
                    drop((dest, file));
                    let Some(StoryFilmSource::PullRequest { repository, number }) = &start.key.fallback else {
                        return Err(status_of_show_file(&error));
                    };
                    let id = PullRequestId {
                        repository: repository.clone(),
                        number: *number,
                    };
                    fetch_from_pull_request(start, &id, cancel)
                }
            }
        }
    }
}

fn begin(cache_root: &Path) -> Result<(TempFilm, File), StoryFilmStatus> {
    StoryFilmCache::with_limits(cache_root.to_path_buf(), u64::MAX, usize::MAX)
        .begin_temp_file()
        .map(|(path, file)| (TempFilm(path), file))
        .map_err(|error| {
            tracing::warn!(op = "story_film", %error, "could not make a file for a story film");
            StoryFilmStatus::Unavailable
        })
}

fn fetch_from_pull_request(
    start: &FilmJobStart,
    id: &PullRequestId,
    cancel: &AtomicBool,
) -> Result<FetchOutcome, StoryFilmStatus> {
    let started = Instant::now();
    let client = start
        .gh_program
        .clone()
        .map(GhClient::with_program)
        .or_else(GhClient::resolve)
        .ok_or(StoryFilmStatus::Unavailable)?;
    let html =
        fetch_rendered_description(&client, cancel, id, FILM_GH_TIMEOUT).map_err(|_| StoryFilmStatus::Unavailable)?;
    let origins: Vec<&str> = start.allowed_origins.iter().map(String::as_str).collect();
    let mut refused = None;
    for address in film_addresses(&html, &origins) {
        if cancel.load(Ordering::Acquire) {
            return Err(StoryFilmStatus::Unavailable);
        }
        let media = media_path(&address);
        if media.is_some() && media == start.kept_media {
            return Ok(FetchOutcome::Unchanged);
        }
        let remaining = FILM_DOWNLOAD_TIMEOUT.saturating_sub(started.elapsed());
        let (file, mut dest) = begin(&start.cache_root)?;
        match download_film_to_file(&address, &origins, remaining, &mut dest) {
            Ok((metadata, sha256)) => {
                return Ok(FetchOutcome::Fetched(FetchedFilm {
                    file,
                    metadata,
                    sha256,
                    media,
                }));
            }
            // This file is not a film that the home can send, but a later one can be.
            Err(FilmDownloadError::Inspect(error)) => {
                refused.get_or_insert(status_of_inspection(error));
            }
            Err(error) => return Err(status_of_download(&error)),
        }
    }
    Err(refused.unwrap_or(StoryFilmStatus::NotFound))
}

const fn status_of_inspection(error: FilmInspectError) -> StoryFilmStatus {
    match error {
        FilmInspectError::TooLarge => StoryFilmStatus::TooLarge,
        FilmInspectError::Unsupported => StoryFilmStatus::Unsupported,
    }
}

const fn status_of_download(error: &FilmDownloadError) -> StoryFilmStatus {
    match error {
        FilmDownloadError::Inspect(error) => status_of_inspection(*error),
        FilmDownloadError::Download(DescriptionDownloadError::TooLarge) => StoryFilmStatus::TooLarge,
        FilmDownloadError::Download(DescriptionDownloadError::Status(404 | 410)) => StoryFilmStatus::NotFound,
        FilmDownloadError::Download(
            DescriptionDownloadError::InvalidHost
            | DescriptionDownloadError::Redirect
            | DescriptionDownloadError::Download
            | DescriptionDownloadError::Status(_),
        )
        | FilmDownloadError::Io => StoryFilmStatus::Unavailable,
    }
}

const fn status_of_show_file(error: &ShowFileInspectError) -> StoryFilmStatus {
    match error {
        ShowFileInspectError::Open(ShowFileError::Io(_)) => StoryFilmStatus::Unavailable,
        ShowFileInspectError::Open(
            ShowFileError::NotFound
            | ShowFileError::OutsideSessionFolder
            | ShowFileError::Symlink
            | ShowFileError::NotRegularFile
            | ShowFileError::WrongUser,
        ) => StoryFilmStatus::NotFound,
        ShowFileInspectError::Inspect(error) => status_of_inspection(*error),
    }
}
