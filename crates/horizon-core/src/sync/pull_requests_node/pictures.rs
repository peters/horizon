//! Home-side `pull-request-pictures-v1`: a small JPEG copy of the first picture in the description of a listed pull
//! request.
//!
//! The home asks GitHub for the rendered description of one pull request. GitHub writes a short-lived signed address in
//! it, so the download needs no token. That address is a secret: it stays in the worker, and no log and no reply has it.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::TryRecvError;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{MAX_PULL_REQUEST_PICTURE_BYTES, PullRequestPictureStatus, PullRequestRow};
use pulldown_cmark::{Event, Parser, Tag};

use crate::picture::{PictureError, PreviewPicture, decode_preview};
use crate::repo_clone::{DEFAULT_GITHUB_HOST, GhCall, GhClient, GhError, classify_call_failure, spawn_gh_call};
use crate::sync::frame_jpeg::encode_rgb_jpeg;

/// GitHub serves the pictures of a rendered description from this origin only. The trailing slash ends the host name.
const PICTURE_ORIGIN: &str = "https://private-user-images.githubusercontent.com/";

/// Address of an uploaded file in the source of a description.
const ATTACHMENT_ADDRESS: &str = "https://github.com/user-attachments/assets/";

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

const QUERY: &str = "query=query($owner:String!,$name:String!,$number:Int!){\
    repository(owner:$owner,name:$name){pullRequest(number:$number){bodyHTML}}}";

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct PullRequestId {
    repository: String,
    number: u64,
}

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
    #[error("the download failed")]
    Download,
    #[error("the download ended with status {0}")]
    Status(u16),
    #[error(transparent)]
    Picture(#[from] PictureError),
}

/// Gets a few pictures at a time, and keeps the pictures of the pull requests in the last list.
pub(super) struct PullRequestPictures {
    origin: String,
    listed: HashMap<PullRequestId, Listed>,
    pictures: HashMap<PullRequestId, Kept>,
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
            listed, pictures, jobs, ..
        } = self;
        jobs.retain(|job| {
            let Some(picture) = job.result(now) else {
                return true;
            };
            if is_current(listed, &job.id, job.updated_ms) {
                let updated_ms = job.updated_ms;
                pictures.insert(job.id.clone(), Kept { updated_ms, picture });
            }
            false
        });
    }

    /// Answers from the kept pictures. Starts a job when the picture is not there and fewer than [`MAX_JOBS`] run.
    pub(super) fn answer(
        &mut self,
        repository: String,
        number: u64,
        gh_program: Option<&Path>,
        now: Instant,
    ) -> Result<Vec<u8>, PullRequestPictureStatus> {
        let id = PullRequestId { repository, number };
        let Some(&Listed {
            updated_ms,
            has_picture,
        }) = self.listed.get(&id)
        else {
            return Err(PullRequestPictureStatus::Failed);
        };
        if !has_picture {
            return Err(PullRequestPictureStatus::None);
        }
        match self.pictures.get(&id).map(|kept| &kept.picture) {
            Some(Picture::Jpeg(jpeg)) => return Ok(jpeg.clone()),
            Some(Picture::Missing) => return Err(PullRequestPictureStatus::None),
            Some(Picture::Failed { at }) if now.saturating_duration_since(*at) < FAILED_COOLDOWN => {
                return Err(PullRequestPictureStatus::Failed);
            }
            Some(Picture::Failed { .. }) | None => {}
        }
        let is_running = self.jobs.iter().any(|job| job.id == id && job.updated_ms == updated_ms);
        if !is_running && self.jobs.len() < MAX_JOBS {
            let client = gh_program.map(|program| GhClient::with_program(program.to_owned()));
            let call = spawn_picture_call(client, id.clone(), self.origin.clone());
            self.jobs.push(Job { id, updated_ms, call });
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
        let html = rendered_description(client, cancel, &id)?;
        Ok(picture_address(&html, &origin)
            .map(|address| download(&address).and_then(|bytes| small_jpeg(&bytes)))
            .transpose())
    })
}

/// Tells if `description` shows a picture that a person uploaded to GitHub. A picture on another host does not count.
pub(super) fn has_picture(description: &str) -> bool {
    Parser::new(description).any(|event| match event {
        Event::Start(Tag::Image { dest_url, .. }) => dest_url.starts_with(ATTACHMENT_ADDRESS),
        Event::Html(html) | Event::InlineHtml(html) => html.contains("<img") && html.contains(ATTACHMENT_ADDRESS),
        _ => false,
    })
}

fn rendered_description(client: &GhClient, cancel: &AtomicBool, id: &PullRequestId) -> Result<String, GhError> {
    let (owner, name) = id.repository.split_once('/').ok_or(GhError::InvalidJson)?;
    let client = client.clone().with_timeout(GH_TIMEOUT);
    let output = client.run(
        &[
            "api",
            "graphql",
            "--hostname",
            DEFAULT_GITHUB_HOST,
            "-f",
            QUERY,
            "-f",
            &format!("owner={owner}"),
            "-f",
            &format!("name={name}"),
            "-F",
            &format!("number={}", id.number),
        ],
        cancel,
    )?;
    if !output.status.success() {
        return Err(classify_call_failure(&output));
    }
    let response: serde_json::Value = serde_json::from_slice(&output.stdout).map_err(|_| GhError::InvalidJson)?;
    response
        .pointer("/data/repository/pullRequest/bodyHTML")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .ok_or(GhError::InvalidJson)
}

/// The address of the first picture in `html` that `origin` serves. GitHub escapes quotes and angle brackets in text and
/// in attributes, so a description cannot write a tag that GitHub did not make.
fn picture_address(html: &str, origin: &str) -> Option<String> {
    html.split("<img").skip(1).find_map(|rest| {
        let tag = rest.split('>').next()?;
        let (_, value) = tag.split_once(" src=\"")?;
        let (address, _) = value.split_once('"')?;
        address.starts_with(origin).then(|| address.replace("&amp;", "&"))
    })
}

/// The errors of `ureq` can contain the address, so only the kind of a failure leaves this function.
fn download(address: &str) -> Result<Vec<u8>, PictureFailure> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(DOWNLOAD_TIMEOUT))
        .build()
        .into();
    let mut response = agent.get(address).call().map_err(|_| PictureFailure::Download)?;
    let status = response.status().as_u16();
    if status != 200 {
        return Err(PictureFailure::Status(status));
    }
    let body = response.body_mut().with_config().limit(MAX_DOWNLOAD_BYTES);
    body.read_to_vec().map_err(|error| match error {
        ureq::Error::BodyExceedsLimit(_) => PictureError::TooLarge.into(),
        _ => PictureFailure::Download,
    })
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
