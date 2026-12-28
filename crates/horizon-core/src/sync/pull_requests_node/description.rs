//! Shared GitHub pull request description helpers for `pull-request-pictures-v1`
//! and `story-films-v1`.
//!
//! Fetches rendered `bodyHTML`, applies the shared media host rule, extracts
//! picture and moving-picture addresses, and downloads bytes with strict size,
//! timeout, and no-redirect bounds. Signed addresses stay inside the worker and
//! never appear in error messages or logs.

use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use pulldown_cmark::{Event, Parser, Tag};
use sha2::{Digest as _, Sha256};
use url::Url;

use crate::repo_clone::{DEFAULT_GITHUB_HOST, GhClient, GhError, classify_call_failure};
use crate::stories::film_media::{FilmInspectError, FilmKind, FilmMetadata, inspect_film_reader, sniff_film_kind};

/// GitHub serves both uploaded pictures/GIFs and uploaded videos in rendered
/// pull request `bodyHTML` from this origin (`<img src="...">` and
/// `<video src="...">`).
pub(crate) const GITHUB_MEDIA_ORIGIN: &str = "https://private-user-images.githubusercontent.com/";

/// Address prefix of an uploaded file in raw pull request markdown `body`.
pub(crate) const ATTACHMENT_ADDRESS: &str = "https://github.com/user-attachments/assets/";

/// The number of files of one description that a home tries as the film.
pub(crate) const MAX_FILM_ADDRESSES: usize = 4;

const BODY_HTML_QUERY: &str = "query=query($owner:String!,$name:String!,$number:Int!){\
    repository(owner:$owner,name:$name){pullRequest(number:$number){bodyHTML}}}";

/// Stable identity of one GitHub pull request (`owner/repo`, `#number`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PullRequestId {
    pub(crate) repository: String,
    pub(crate) number: u64,
}

/// Typed download failures that never embed the signed request URL.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum DescriptionDownloadError {
    #[error("the address host is not allowed")]
    InvalidHost,
    #[error("the download attempted a redirect")]
    Redirect,
    #[error("the download failed")]
    Download,
    #[error("the download ended with status {0}")]
    Status(u16),
    #[error("the download exceeded the size limit")]
    TooLarge,
}

/// Typed outcome when streaming and inspecting a pull request film download.
#[derive(Debug, thiserror::Error)]
pub(crate) enum FilmDownloadError {
    #[error(transparent)]
    Download(#[from] DescriptionDownloadError),
    #[error(transparent)]
    Inspect(#[from] FilmInspectError),
    #[error("could not write downloaded film to cache")]
    Io,
}

/// Fetches the rendered `bodyHTML` of one pull request through `gh api graphql`.
pub(crate) fn fetch_rendered_description(
    client: &GhClient,
    cancel: &AtomicBool,
    id: &PullRequestId,
    timeout: Duration,
) -> Result<String, GhError> {
    let (owner, name) = id.repository.split_once('/').ok_or(GhError::InvalidJson)?;
    let client = client.clone().with_timeout(timeout);
    let output = client.run(
        &[
            "api",
            "graphql",
            "--hostname",
            DEFAULT_GITHUB_HOST,
            "-f",
            BODY_HTML_QUERY,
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

/// Returns `true` when `address` parses as a URL matching the exact scheme,
/// host, and port of one of `allowed_origins` with no embedded credentials.
pub(crate) fn is_allowed_media_address(address: &str, allowed_origins: &[&str]) -> bool {
    let Ok(parsed) = Url::parse(address) else {
        return false;
    };
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    allowed_origins.iter().any(|origin| {
        address.starts_with(origin)
            && Url::parse(origin).is_ok_and(|allowed| {
                parsed.scheme() == allowed.scheme()
                    && allowed.host_str().is_some_and(|h| h.eq_ignore_ascii_case(host))
                    && parsed.port_or_known_default() == allowed.port_or_known_default()
            })
    })
}

/// Returns the first `<img src="...">` address in `html` permitted by `allowed_origins`.
pub(crate) fn first_picture_address(html: &str, allowed_origins: &[&str]) -> Option<String> {
    html.split("<img").skip(1).find_map(|rest| {
        let tag = rest.split('>').next()?;
        let address = extract_tag_attr(tag, "src")?;
        is_allowed_media_address(&address, allowed_origins).then_some(address)
    })
}

/// Returns the addresses in `html` that can be a moving picture, in document
/// order: `<video src>`, `<img src="...gif">` and `<a href="...(mp4|gif)">` that
/// `allowed_origins` permits.
///
/// Only the bytes tell if a GIF moves, so a caller tries the next address when
/// one is a still picture. The same uploaded file comes once, and at most
/// [`MAX_FILM_ADDRESSES`] files come back.
pub(crate) fn film_addresses(html: &str, allowed_origins: &[&str]) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let mut cursor = html;
    while found.len() < MAX_FILM_ADDRESSES
        && let Some(lt) = cursor.find('<')
    {
        cursor = &cursor[lt + 1..];
        let Some(gt) = cursor.find('>') else {
            break;
        };
        let tag = &cursor[..gt];
        cursor = &cursor[gt + 1..];
        if let Some(address) = film_address_of_tag(tag)
            && is_allowed_media_address(&address, allowed_origins)
            && !found.iter().any(|known| media_path(known) == media_path(&address))
        {
            found.push(address);
        }
    }
    found
}

fn film_address_of_tag(tag: &str) -> Option<String> {
    let (name, attrs) = split_tag_name(tag)?;
    let (attr, extensions): (&str, &[&str]) = if name.eq_ignore_ascii_case("video") {
        return extract_tag_attr(attrs, "src");
    } else if name.eq_ignore_ascii_case("img") {
        ("src", &["gif"])
    } else if name.eq_ignore_ascii_case("a") {
        ("href", &["mp4", "gif"])
    } else {
        return None;
    };
    extract_tag_attr(attrs, attr).filter(|address| url_path_has_extension(address, extensions))
}

/// The part of a media address that names the uploaded file. GitHub signs the rest again for each answer.
pub(crate) fn media_path(address: &str) -> Option<String> {
    Url::parse(address).ok().map(|url| url.path().to_owned())
}

/// Tells if raw markdown `description` embeds a picture uploaded to GitHub.
pub(crate) fn has_markdown_picture(description: &str) -> bool {
    Parser::new(description).any(|event| match event {
        Event::Start(Tag::Image { dest_url, .. }) => dest_url.starts_with(ATTACHMENT_ADDRESS),
        Event::Html(html) | Event::InlineHtml(html) => html.contains("<img") && html.contains(ATTACHMENT_ADDRESS),
        _ => false,
    })
}

/// Tells if raw markdown `description` clearly embeds a GitHub uploaded video
/// when rendered `bodyHTML` is not available.
pub(crate) fn has_markdown_film(description: &str) -> bool {
    Parser::new(description).any(|event| match event {
        Event::Html(html) | Event::InlineHtml(html) => html.contains("<video") && html.contains(ATTACHMENT_ADDRESS),
        Event::Text(text) => text.split_whitespace().any(|word| word.starts_with(ATTACHMENT_ADDRESS)),
        _ => false,
    })
}

/// Downloads `address` into memory with no redirects, host enforcement, timeout,
/// and strict `max_bytes` limit.
pub(crate) fn download_bounded(
    address: &str,
    allowed_origins: &[&str],
    timeout: Duration,
    max_bytes: u64,
) -> Result<Vec<u8>, DescriptionDownloadError> {
    if !is_allowed_media_address(address, allowed_origins) {
        return Err(DescriptionDownloadError::InvalidHost);
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(timeout))
        .build()
        .into();
    let mut response = agent
        .get(address)
        .call()
        .map_err(|_| DescriptionDownloadError::Download)?;
    let status = response.status().as_u16();
    if (300..=399).contains(&status) {
        return Err(DescriptionDownloadError::Redirect);
    }
    if status != 200 {
        return Err(DescriptionDownloadError::Status(status));
    }
    let body = response.body_mut().with_config().limit(max_bytes);
    body.read_to_vec().map_err(|error| match error {
        ureq::Error::BodyExceedsLimit(_) => DescriptionDownloadError::TooLarge,
        _ => DescriptionDownloadError::Download,
    })
}

/// Streams a film download directly into `dest` without buffering the whole
/// file in RAM, sniffing magic bytes early to enforce the MP4 (24 MiB) or GIF
/// (10 MiB) size ceiling and returning verified metadata plus SHA-256 digest.
pub(crate) fn download_film_to_file(
    address: &str,
    allowed_origins: &[&str],
    timeout: Duration,
    dest: &mut File,
) -> Result<(FilmMetadata, [u8; 32]), FilmDownloadError> {
    if !is_allowed_media_address(address, allowed_origins) {
        return Err(DescriptionDownloadError::InvalidHost.into());
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(timeout))
        .build()
        .into();
    let mut response = agent
        .get(address)
        .call()
        .map_err(|_| FilmDownloadError::Download(DescriptionDownloadError::Download))?;
    let status = response.status().as_u16();
    if (300..=399).contains(&status) {
        return Err(DescriptionDownloadError::Redirect.into());
    }
    if status != 200 {
        return Err(DescriptionDownloadError::Status(status).into());
    }

    let mut reader = response.body_mut().as_reader();
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut head = [0u8; 16];
    let mut head_len = 0usize;
    let mut kind: Option<FilmKind> = None;
    let mut written = 0u64;

    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|_| FilmDownloadError::Download(DescriptionDownloadError::Download))?;
        if n == 0 {
            break;
        }
        if head_len < head.len() {
            let take = (head.len() - head_len).min(n);
            head[head_len..head_len + take].copy_from_slice(&buf[..take]);
            head_len += take;
            if head_len >= 12 && kind.is_none() {
                kind = Some(sniff_film_kind(&head[..head_len]).ok_or(FilmInspectError::Unsupported)?);
            }
        }
        let cap = kind.map_or(horizon_sync_protocol::MAX_STORY_FILM_BYTES, FilmKind::max_bytes);
        written = written.saturating_add(n as u64);
        if written > cap {
            return Err(FilmInspectError::TooLarge.into());
        }
        dest.write_all(&buf[..n]).map_err(|_| FilmDownloadError::Io)?;
        hasher.update(&buf[..n]);
    }
    if kind.is_none() {
        return Err(FilmInspectError::Unsupported.into());
    }
    dest.flush().map_err(|_| FilmDownloadError::Io)?;
    dest.seek(SeekFrom::Start(0)).map_err(|_| FilmDownloadError::Io)?;
    let metadata = inspect_film_reader(dest, written)?;
    Ok((metadata, hasher.finalize().into()))
}

fn split_tag_name(tag: &str) -> Option<(&str, &str)> {
    let trimmed = tag.trim_start();
    let end = trimmed
        .find(|ch: char| ch.is_ascii_whitespace() || ch == '/')
        .unwrap_or(trimmed.len());
    let name = &trimmed[..end];
    (!name.is_empty()).then_some((name, &trimmed[end..]))
}

/// Extracts a double-quoted HTML attribute bounded by leading whitespace so
/// `data-canonical-src="..."` never matches `src="..."`.
fn extract_tag_attr(attrs: &str, name: &str) -> Option<String> {
    let needle = format!("{name}=\"");
    let bytes = attrs.as_bytes();
    let mut search = 0usize;
    while let Some(rel) = attrs[search..].find(&needle) {
        let idx = search + rel;
        let preceded_by_ws = idx > 0 && bytes[idx - 1].is_ascii_whitespace();
        if preceded_by_ws {
            let rest = &attrs[idx + needle.len()..];
            let (value, _) = rest.split_once('"')?;
            return Some(value.replace("&amp;", "&"));
        }
        search = idx + needle.len();
    }
    None
}

fn url_path_has_extension(address: &str, exts: &[&str]) -> bool {
    let Ok(parsed) = Url::parse(address) else {
        return false;
    };
    let path = parsed.path();
    let Some((_, ext)) = path.rsplit_once('.') else {
        return false;
    };
    exts.iter().any(|wanted| ext.eq_ignore_ascii_case(wanted))
}

#[cfg(test)]
mod tests;
