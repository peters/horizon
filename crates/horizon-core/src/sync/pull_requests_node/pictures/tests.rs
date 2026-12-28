use std::io::Cursor;

use image::{ImageFormat, Rgba, RgbaImage};

use super::*;

const PHOTO: &str = "https://private-user-images.githubusercontent.com/1/2.png?jwt=a&amp;x=b";

fn png(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
    let picture = RgbaImage::from_fn(width, height, |x, y| Rgba(pixel(x, y)));
    let mut bytes = Vec::new();
    picture
        .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
        .expect("png");
    bytes
}

#[test]
fn sync_pull_requests_node_picture_counts_only_uploads_to_github() {
    let upload = "https://github.com/user-attachments/assets/1b2c";
    for description in [
        format!("## Visual evidence\n\n![The gate]({upload})"),
        format!("Text <img width=\"300\" src=\"{upload}\"> text"),
        format!("<img src=\"{upload}\">\n"),
    ] {
        assert!(has_picture(&description), "{description}");
    }
    for description in [
        String::new(),
        format!("Read [the picture]({upload})"),
        format!("```\n![The gate]({upload})\n```"),
        "![Badge](https://img.example/badge.svg)".into(),
    ] {
        assert!(!has_picture(&description), "{description}");
    }
}

#[test]
fn sync_pull_requests_node_picture_address_must_be_at_the_github_origin() {
    let expected = PHOTO.replace("&amp;", "&");
    let html = format!("<p><img src=\"https://camo.example/x\"><a href=\"y\"><img width=\"3\" src=\"{PHOTO}\"></a>");
    assert_eq!(picture_address(&html, PICTURE_ORIGIN), Some(expected));

    for html in [
        String::new(),
        "<img alt=\"none\">".into(),
        "<img src=\"http://private-user-images.githubusercontent.com/1.png\">".into(),
        "<img src=\"https://private-user-images.githubusercontent.com.evil.example/1.png\">".into(),
        "<img src=\"https://private-user-images.githubusercontent.com@evil.example/1.png\">".into(),
        format!("<p>&lt;img src=\"{PHOTO}\"&gt;</p>"),
        format!("<a href=\"{PHOTO}\">"),
    ] {
        assert_eq!(picture_address(&html, PICTURE_ORIGIN), None, "{html}");
    }
}

#[test]
fn sync_pull_requests_node_picture_copy_is_small_and_opaque() {
    let clear = small_jpeg(&png(40, 20, |_, _| [0, 0, 0, 0])).expect("jpeg");
    let copy = image::load_from_memory(&clear).expect("decode").to_rgb8();
    assert_eq!(copy.dimensions(), (40, 20));
    assert!(copy.pixels().all(|px| px.0.iter().all(|channel| *channel > 250)));

    // Noise is the worst case for a JPEG.
    let noise = png(2_000, 1_000, |x, y| {
        let mixed = (x.wrapping_mul(2_654_435_761) ^ y.wrapping_mul(3_266_489_917)).wrapping_mul(668_265_263);
        let [red, green, blue, _] = mixed.to_be_bytes();
        [red, green, blue, 255]
    });
    match small_jpeg(&noise) {
        Ok(jpeg) => assert!(jpeg.len() <= MAX_PULL_REQUEST_PICTURE_BYTES),
        Err(error) => assert_eq!(error, PictureError::TooLarge.into()),
    }
    let large = small_jpeg(&png(4_000, 1_000, |x, _| {
        [u8::try_from(x / 16).unwrap_or(u8::MAX), 90, 90, 255]
    }))
    .expect("jpeg");
    let copy = image::load_from_memory(&large).expect("decode");
    assert_eq!((copy.width(), copy.height()), (MAX_SIDE, MAX_SIDE / 4));
    assert_eq!(small_jpeg(b"<svg/>"), Err(PictureError::Unreadable.into()));
}

#[cfg(unix)]
mod gh_process {
    use std::fs;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::path::PathBuf;

    use serde_json::json;
    use tempfile::TempDir;

    use super::*;
    use crate::sync::repo_clone_node::tests::write_executable_script;

    struct Fixture {
        dir: TempDir,
        gh: PathBuf,
        pictures: PullRequestPictures,
    }

    impl Fixture {
        /// A stand-in `gh` that shows one picture of a server on this computer. The server answers each request with
        /// `response`.
        fn new(response: Vec<u8>) -> Self {
            let dir = TempDir::new().expect("tempdir");
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
            let origin = format!("http://{}/", listener.local_addr().expect("address"));
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { return };
                    let request = BufReader::new(stream.try_clone().expect("stream"));
                    let _ = request
                        .lines()
                        .map_while(Result::ok)
                        .take_while(|line| !line.is_empty())
                        .count();
                    let _ = stream.write_all(&response);
                }
            });
            let html = format!("<img src=\"{origin}1.png?jwt=secret\">");
            let answer = json!({"data": {"repository": {"pullRequest": {"bodyHTML": html}}}});
            fs::write(dir.path().join("out"), answer.to_string()).expect("answer");
            let script = format!(
                "#!/bin/sh\necho \"$*\" >> \"{dir}/calls\"\ncat \"{dir}/out\"\n",
                dir = dir.path().display()
            );
            Self {
                gh: write_executable_script(dir.path(), "gh", &script),
                pictures: PullRequestPictures::with_origin(origin),
                dir,
            }
        }

        fn ask(&mut self, number: u64, now: Instant) -> Result<Vec<u8>, PullRequestPictureStatus> {
            self.pictures.poll(now);
            self.pictures
                .answer("acme/parking-web".into(), number, Some(&self.gh), now)
        }

        /// Asks at the fixed time `now` until the job ends.
        fn settle(&mut self, number: u64, now: Instant) -> Result<Vec<u8>, PullRequestPictureStatus> {
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                let answer = self.ask(number, now);
                if answer != Err(PullRequestPictureStatus::Loading) {
                    return answer;
                }
                assert!(Instant::now() < deadline, "the job did not end");
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        fn calls(&self) -> Vec<String> {
            let calls = fs::read_to_string(self.dir.path().join("calls")).unwrap_or_default();
            calls.lines().map(str::to_owned).collect()
        }
    }

    fn http(status: &str, headers: &str, body: &[u8]) -> Vec<u8> {
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\n{headers}Connection: close\r\n\r\n",
            body.len()
        );
        [head.as_bytes(), body].concat()
    }

    fn row(number: u64, updated_ms: u64, has_picture: bool) -> PullRequestRow {
        PullRequestRow {
            repository: "acme/parking-web".into(),
            number,
            updated_ms,
            has_picture,
            ..Default::default()
        }
    }

    #[test]
    fn sync_pull_requests_node_picture_is_kept_until_the_pull_request_changes() {
        let mut fx = Fixture::new(http("200 OK", "", &png(8, 4, |_, _| [9, 9, 9, 255])));
        let now = Instant::now();
        fx.pictures.set_list(&[row(7, 1, true), row(8, 1, false)]);

        assert_eq!(fx.ask(7, now), Err(PullRequestPictureStatus::Loading));
        let jpeg = fx.settle(7, now).expect("picture");
        assert_eq!(image::load_from_memory(&jpeg).expect("jpeg").width(), 8);
        fx.pictures.set_list(&[row(7, 1, true)]);
        assert_eq!(fx.ask(7, now), Ok(jpeg));
        let calls = fx.calls();
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert!(
            calls[0].ends_with("-f owner=acme -f name=parking-web -F number=7"),
            "{calls:?}"
        );

        fx.pictures.set_list(&[row(7, 2, true)]);
        assert_eq!(fx.ask(7, now), Err(PullRequestPictureStatus::Loading));
        assert!(fx.settle(7, now).is_ok());
        assert_eq!(fx.calls().len(), 2);
    }

    #[test]
    fn sync_pull_requests_node_picture_needs_a_listed_pull_request_with_a_picture() {
        let mut fx = Fixture::new(http("200 OK", "", b""));
        let now = Instant::now();
        assert_eq!(fx.ask(7, now), Err(PullRequestPictureStatus::Failed));
        fx.pictures.set_list(&[row(8, 1, false)]);
        assert_eq!(fx.ask(7, now), Err(PullRequestPictureStatus::Failed));
        assert_eq!(fx.ask(8, now), Err(PullRequestPictureStatus::None));
        assert!(fx.calls().is_empty(), "a refused request must not start gh");
    }

    #[test]
    fn sync_pull_requests_node_picture_runs_a_few_jobs_at_a_time() {
        let mut fx = Fixture::new(http("200 OK", "", &png(8, 4, |_, _| [9, 9, 9, 255])));
        let now = Instant::now();
        let rows: Vec<_> = (1..=5).map(|number| row(number, 1, true)).collect();
        fx.pictures.set_list(&rows);
        for number in 1..=5 {
            let answer = fx.pictures.answer("acme/parking-web".into(), number, Some(&fx.gh), now);
            assert_eq!(answer, Err(PullRequestPictureStatus::Loading));
        }
        assert_eq!(fx.pictures.jobs.len(), MAX_JOBS);
        for number in 1..=5 {
            assert!(fx.settle(number, now).is_ok(), "{number}");
        }
        assert_eq!(fx.calls().len(), 5);
    }

    #[test]
    fn sync_pull_requests_node_picture_failure_waits_before_the_next_try() {
        let redirect = http("302 Found", "Location: http://127.0.0.1:9/\r\n", b"");
        for response in [redirect, http("404 Not Found", "", b""), http("200 OK", "", b"<svg/>")] {
            let mut fx = Fixture::new(response);
            let now = Instant::now();
            fx.pictures.set_list(&[row(7, 1, true)]);
            assert_eq!(fx.settle(7, now), Err(PullRequestPictureStatus::Failed));
            assert_eq!(fx.ask(7, now), Err(PullRequestPictureStatus::Failed));
            assert_eq!(fx.calls().len(), 1);
            let later = now + FAILED_COOLDOWN;
            assert_eq!(fx.ask(7, later), Err(PullRequestPictureStatus::Loading));
        }
    }

    #[test]
    fn sync_pull_requests_node_picture_errors_do_not_contain_the_signed_address() {
        // Nothing listens on this port.
        let error = download_bounded(
            "http://127.0.0.1:1/1.png?jwt=secret",
            &["http://127.0.0.1:1/"],
            DOWNLOAD_TIMEOUT,
            MAX_DOWNLOAD_BYTES,
        )
        .expect_err("no server");
        assert_eq!(error, DescriptionDownloadError::Download);
        assert!(!format!("{error} {error:?}").contains("jwt"));
    }

    #[test]
    fn sync_pull_requests_node_picture_answers_for_story_pr_outside_list_and_refuses_others() {
        let body = png(32, 24, |_, _| [10, 20, 30, 255]);
        let mut fx = Fixture::new(http("200 OK", "", &body));
        let now = Instant::now();

        // Empty list: unrelated PR is refused.
        assert_eq!(
            fx.pictures
                .answer_with_story_fallback("example/board".into(), 99, None, Some(&fx.gh), now),
            Err(PullRequestPictureStatus::Failed)
        );
        assert!(fx.calls().is_empty());

        // PR owned by a story with has_picture = No returns None without calling gh.
        let story_no = StoryPrSnapshotMeta {
            updated_ms: 5_000,
            has_picture: MediaPresence::No,
            has_film: MediaPresence::No,
        };
        assert_eq!(
            fx.pictures
                .answer_with_story_fallback("example/board".into(), 99, Some(story_no), Some(&fx.gh), now),
            Err(PullRequestPictureStatus::None)
        );
        assert!(fx.calls().is_empty());

        // PR owned by a story with has_picture = Yes fetches with one gh call even when not listed.
        let story_yes = StoryPrSnapshotMeta {
            updated_ms: 5_000,
            has_picture: MediaPresence::Yes,
            has_film: MediaPresence::No,
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        let jpeg = loop {
            fx.pictures.poll(now);
            match fx
                .pictures
                .answer_with_story_fallback("example/board".into(), 99, Some(story_yes), Some(&fx.gh), now)
            {
                Err(PullRequestPictureStatus::Loading) => {
                    assert!(Instant::now() < deadline, "timed out waiting for story PR picture");
                    std::thread::yield_now();
                }
                other => break other.expect("story PR jpeg"),
            }
        };
        assert!(jpeg.starts_with(&[0xFF, 0xD8, 0xFF]));
        assert_eq!(fx.calls().len(), 1);
    }
}
