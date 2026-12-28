//! Home-side `pull-request-pictures-v1`: a small JPEG copy of the first picture in the description of a listed pull
//! request.
//!
//! The home asks GitHub for the rendered description of one pull request. GitHub writes a short-lived signed address in
//! it, so the download needs no token. That address is a secret: it stays in the worker, and no log and no reply has it.

use std::collections::HashMap;
use std::path::Path;
use std::sync::mpsc::TryRecvError;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{MAX_PULL_REQUEST_PICTURE_BYTES, PullRequestPictureStatus, PullRequestRow};

use super::description::{
    DescriptionDownloadError, GITHUB_MEDIA_ORIGIN, PullRequestId, download_bounded, fetch_rendered_description,
    first_picture_address,
};
use crate::picture::{PictureError, PreviewPicture, decode_preview};
use crate::repo_clone::{GhCall, GhClient, spawn_gh_call};
use crate::stories::{MediaPresence, StoryPrSnapshotMeta};
use crate::sync::frame_jpeg::encode_rgb_jpeg;

/// GitHub serves the pictures of a rendered description from this origin only. The trailing slash ends the host name.
const PICTURE_ORIGIN: &str = GITHUB_MEDIA_ORIGIN;

const GH_TIMEOUT: Duration = Duration::from_secs(15);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(20);

/// GitHub accepts pictures of up to 10 MB.
const MAX_DOWNLOAD_BYTES: u64 = 12 * 1024 * 1024;

/// How long a failure answers requests for the same picture before the home tries again.
const FAILED_COOLDOWN: Duration = Duration::from_mins(1);

/// A first look at a list needs many pictures, and each takes some seconds.
const MAX_JOBS: usize = 3;

const MAX_SIDE: u32 = 960;
const JPEG_QUALITIES: [u8; 3] = [80, 60, 40];

/// Maximum number of story-only (non-listed) pull request pictures retained in memory.
const MAX_STORY_FALLBACK_PICTURES: usize = 64;

#[derive(Clone, Copy)]
struct Listed {
    updated_ms: u64,
    has_picture: bool,
}

enum Picture {
    Jpeg(Vec<u8>),
    Missing,
    Failed { at: Instant },
}

struct Kept {
    updated_ms: u64,
    picture: Picture,
}

struct Job {
    id: PullRequestId,
    updated_ms: u64,
    from_story: bool,
    call: GhCall<Result<Option<Vec<u8>>, PictureFailure>>,
}

impl Job {
    /// The result of the job, or nothing while it runs.
    fn result(&self, now: Instant) -> Option<Picture> {
        let failed = Picture::Failed { at: now };
        Some(match self.call.try_recv() {
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => failed,
            Ok(Ok(Ok(Some(jpeg)))) => Picture::Jpeg(jpeg),
            Ok(Ok(Ok(None))) => Picture::Missing,
            Ok(Ok(Err(error))) => {
                tracing::warn!(%error, "could not get the picture of a pull request");
                failed
            }
            Ok(Err(error)) => {
                tracing::warn!(%error, "could not read the description of a pull request");
                failed
            }
        })
    }
}

#[derive(Debug, PartialEq, thiserror::Error)]
enum PictureFailure {
    #[error(transparent)]
    Download(#[from] DescriptionDownloadError),
    #[error(transparent)]
    Picture(#[from] PictureError),
}

/// Gets a few pictures at a time, and keeps the pictures of the pull requests in the last list
/// plus a bounded cache for pull requests that belong to stories of this home.
pub(super) struct PullRequestPictures {
    origin: String,
    listed: HashMap<PullRequestId, Listed>,
    pictures: HashMap<PullRequestId, Kept>,
    story_pictures: HashMap<PullRequestId, Kept>,
    jobs: Vec<Job>,
}

impl Default for PullRequestPictures {
    fn default() -> Self {
        Self::with_origin(PICTURE_ORIGIN.to_owned())
    }
}

impl PullRequestPictures {
    pub(super) fn with_origin(origin: String) -> Self {
        Self {
            origin,
            listed: HashMap::new(),
            pictures: HashMap::new(),
            story_pictures: HashMap::new(),
            jobs: Vec::new(),
        }
    }

    /// Permits pictures of `rows` only, and removes each picture of a pull request that left the list or changed.
    pub(super) fn set_list(&mut self, rows: &[PullRequestRow]) {
        self.listed = rows
            .iter()
            .map(|row| {
                let id = PullRequestId {
                    repository: row.repository.clone(),
                    number: row.number,
                };
                let listed = Listed {
                    updated_ms: row.updated_ms,
                    has_picture: row.has_picture,
                };
                (id, listed)
            })
            .collect();
        let listed = &self.listed;
        self.pictures.retain(|id, kept| is_current(listed, id, kept.updated_ms));
    }

    /// Takes the results of the finished jobs.
    pub(super) fn poll(&mut self, now: Instant) {
        let Self {
            listed,
            pictures,
            story_pictures,
            jobs,
            ..
        } = self;
        jobs.retain(|job| {
            let Some(picture) = job.result(now) else {
                return true;
            };
            if is_current(listed, &job.id, job.updated_ms) {
                let updated_ms = job.updated_ms;
                pictures.insert(job.id.clone(), Kept { updated_ms, picture });
            } else if job.from_story {
                if !story_pictures.contains_key(&job.id)
                    && story_pictures.len() >= MAX_STORY_FALLBACK_PICTURES
                    && let Some(evict) = story_pictures.keys().next().cloned()
                {
                    story_pictures.remove(&evict);
                }
                story_pictures.insert(
                    job.id.clone(),
                    Kept {
                        updated_ms: job.updated_ms,
                        picture,
                    },
                );
            }
            false
        });
    }

    /// Answers from the kept pictures for a listed PR only.
    #[cfg(test)]
    pub(super) fn answer(
        &mut self,
        repository: String,
        number: u64,
        gh_program: Option<&Path>,
        now: Instant,
    ) -> Result<Vec<u8>, PullRequestPictureStatus> {
        self.answer_with_story_fallback(repository, number, None, gh_program, now)
    }

    /// Answers from the kept pictures for a listed pull request or a pull request that belongs to a
    /// story of this home. Starts a job when the picture is not cached and fewer than [`MAX_JOBS`] run.
    pub(super) fn answer_with_story_fallback(
        &mut self,
        repository: String,
        number: u64,
        story_pr: Option<StoryPrSnapshotMeta>,
        gh_program: Option<&Path>,
        now: Instant,
    ) -> Result<Vec<u8>, PullRequestPictureStatus> {
        let id = PullRequestId { repository, number };
        let (updated_ms, has_picture, from_story) = if let Some(&Listed {
            updated_ms,
            has_picture,
        }) = self.listed.get(&id)
        {
            (updated_ms, has_picture, false)
        } else if let Some(meta) = story_pr {
            (meta.updated_ms, meta.has_picture != MediaPresence::No, true)
        } else {
            return Err(PullRequestPictureStatus::Failed);
        };
        if !has_picture {
            return Err(PullRequestPictureStatus::None);
        }
        let store = if from_story {
            &self.story_pictures
        } else {
            &self.pictures
        };
        if let Some(kept) = store
            .get(&id)
            .filter(|kept| !from_story || kept.updated_ms == updated_ms)
        {
            match &kept.picture {
                Picture::Jpeg(jpeg) => return Ok(jpeg.clone()),
                Picture::Missing => return Err(PullRequestPictureStatus::None),
                Picture::Failed { at } if now.saturating_duration_since(*at) < FAILED_COOLDOWN => {
                    return Err(PullRequestPictureStatus::Failed);
                }
                Picture::Failed { .. } => {}
            }
        }
        let is_running = self.jobs.iter().any(|job| job.id == id && job.updated_ms == updated_ms);
        if !is_running && self.jobs.len() < MAX_JOBS {
            let client = gh_program.map(|program| GhClient::with_program(program.to_owned()));
            let call = spawn_picture_call(client, id.clone(), self.origin.clone());
            self.jobs.push(Job {
                id,
                updated_ms,
                from_story,
                call,
            });
        }
        Err(PullRequestPictureStatus::Loading)
    }
}

fn is_current(listed: &HashMap<PullRequestId, Listed>, id: &PullRequestId, updated_ms: u64) -> bool {
    listed.get(id).is_some_and(|row| row.updated_ms == updated_ms)
}

fn spawn_picture_call(
    client: Option<GhClient>,
    id: PullRequestId,
    origin: String,
) -> GhCall<Result<Option<Vec<u8>>, PictureFailure>> {
    spawn_gh_call(client, move |client, cancel| {
        let html = fetch_rendered_description(client, cancel, &id, GH_TIMEOUT)?;
        let origins = [origin.as_str()];
        Ok(first_picture_address(&html, &origins)
            .map(|address| {
                download_bounded(&address, &origins, DOWNLOAD_TIMEOUT, MAX_DOWNLOAD_BYTES)
                    .map_err(map_download_error)
                    .and_then(|bytes| small_jpeg(&bytes))
            })
            .transpose())
    })
}

fn map_download_error(err: DescriptionDownloadError) -> PictureFailure {
    match err {
        DescriptionDownloadError::TooLarge => PictureError::TooLarge.into(),
        other => PictureFailure::Download(other),
    }
}

/// Tells if `description` shows a picture that a person uploaded to GitHub. A picture on another host does not count.
#[cfg(test)]
pub(super) fn has_picture(description: &str) -> bool {
    super::description::has_markdown_picture(description)
}

#[cfg(test)]
fn picture_address(html: &str, origin: &str) -> Option<String> {
    first_picture_address(html, &[origin])
}

/// Decodes the first frame, and writes it as a JPEG within [`MAX_PULL_REQUEST_PICTURE_BYTES`].
fn small_jpeg(bytes: &[u8]) -> Result<Vec<u8>, PictureFailure> {
    let PreviewPicture {
        size: [width, height],
        rgba,
        ..
    } = decode_preview(bytes, MAX_SIDE)?;
    let rgb: Vec<u8> = rgba.as_chunks::<4>().0.iter().flat_map(|px| on_white(*px)).collect();
    JPEG_QUALITIES
        .into_iter()
        .filter_map(|quality| encode_rgb_jpeg(width, height, &rgb, quality))
        .find(|jpeg| jpeg.len() <= MAX_PULL_REQUEST_PICTURE_BYTES)
        .ok_or(PictureFailure::Picture(PictureError::TooLarge))
}

/// A JPEG has no transparency.
fn on_white([red, green, blue, alpha]: [u8; 4]) -> [u8; 3] {
    let alpha = u16::from(alpha);
    [red, green, blue].map(|channel| {
        let mixed = (u16::from(channel) * alpha + 255 * (255 - alpha)) / 255;
        u8::try_from(mixed).unwrap_or(u8::MAX)
    })
}

#[cfg(test)]
mod tests;
