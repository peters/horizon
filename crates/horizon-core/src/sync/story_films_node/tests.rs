use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    MAX_STORY_FILM_CHUNK_BYTES, STORY_FILM_MIME_GIF, STORY_FILM_MIME_MP4, StoryFilmFace, StoryFilmReply,
    StoryFilmRequest, StoryFilmStatus,
};
use sha2::{Digest as _, Sha256};
use tempfile::TempDir;

use super::*;
use crate::stories::{MediaPresence, StoryFilmSource, StoryPrSnapshotMeta, StorySnapshot};

fn mp4_box(kind: [u8; 4], payload: &[u8]) -> Vec<u8> {
    let size = u32::try_from(8 + payload.len()).expect("size");
    let mut out = Vec::with_capacity(8 + payload.len());
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(&kind);
    out.extend_from_slice(payload);
    out
}

fn synthetic_mp4(width: u32, height: u32, mdat_len: usize) -> Vec<u8> {
    let mut mvhd = vec![0u8; 96];
    mvhd[12..16].copy_from_slice(&1_000u32.to_be_bytes());
    mvhd[16..20].copy_from_slice(&3_200u32.to_be_bytes());
    let mut tkhd = vec![0u8; 84];
    tkhd[40..44].copy_from_slice(&0x0001_0000_i32.to_be_bytes());
    tkhd[56..60].copy_from_slice(&0x0001_0000_i32.to_be_bytes());
    tkhd[76..80].copy_from_slice(&(width << 16).to_be_bytes());
    tkhd[80..84].copy_from_slice(&(height << 16).to_be_bytes());
    [
        mp4_box(*b"ftyp", b"isom\x00\x00\x02\x00"),
        mp4_box(
            *b"moov",
            &[mp4_box(*b"mvhd", &mvhd), mp4_box(*b"trak", &mp4_box(*b"tkhd", &tkhd))].concat(),
        ),
        mp4_box(*b"mdat", &vec![0x5A; mdat_len]),
    ]
    .concat()
}

fn synthetic_gif(width: u16, height: u16, delays: &[u16]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"GIF89a");
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes());
    out.extend_from_slice(&[0x80, 0x00, 0x00, 0, 0, 0, 255, 255, 255]);
    for &delay in delays {
        out.extend_from_slice(&[0x21, 0xF9, 0x04, 0x00]);
        out.extend_from_slice(&delay.to_le_bytes());
        out.extend_from_slice(&[0x00, 0x00, 0x2C, 0, 0, 0, 0]);
        out.extend_from_slice(&width.to_le_bytes());
        out.extend_from_slice(&height.to_le_bytes());
        out.extend_from_slice(&[0x00, 0x02, 0x02, 0x4C, 0x01, 0x00]);
    }
    out.push(0x3B);
    out
}

fn ready_feed(entries: Vec<(&str, StoryFilmSource)>) -> StoryFeedState {
    feed_with_versions(entries, HashMap::new())
}

fn feed_with_versions(
    entries: Vec<(&str, StoryFilmSource)>,
    story_prs: HashMap<(String, u64), StoryPrSnapshotMeta>,
) -> StoryFeedState {
    let mut film_sources = HashMap::new();
    for (k, v) in entries {
        film_sources.insert(k.to_owned(), v);
    }
    StoryFeedState::Ready(std::sync::Arc::new(StorySnapshot {
        revision: 1,
        rows: Vec::new(),
        loose: Vec::new(),
        film_sources,
        film_fallbacks: HashMap::new(),
        story_prs,
    }))
}

fn req(film_key: &str, offset: u64, known_sha256: Vec<u8>) -> StoryFilmRequest {
    StoryFilmRequest {
        node_id: "home-1".into(),
        request_id: 1,
        film_key: film_key.into(),
        face: StoryFilmFace::Unspecified as i32,
        offset,
        known_sha256,
    }
}

fn settle(
    svc: &mut StoryFilmsNodeService,
    request: &StoryFilmRequest,
    feed: &StoryFeedState,
    now: Instant,
) -> StoryFilmReply {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let reply = svc.handle(request.clone(), feed, now);
        if reply.status() != StoryFilmStatus::Loading {
            return reply;
        }
        assert!(Instant::now() < deadline, "timed out waiting for story film job");
        std::thread::yield_now();
    }
}

#[test]
fn sync_story_films_node_serves_multi_chunk_show_file_handles_changed_wrong_offset_and_cache_delete() {
    let tmp = TempDir::new().expect("tempdir");
    let session_dir = tmp.path().join("session");
    fs::create_dir_all(&session_dir).expect("mkdir");
    // 300 KiB MP4 so chunk 0 is 256 KiB and chunk 1 is a shorter tail chunk.
    let mp4_v1 = synthetic_mp4(1280, 720, 300 * 1024);
    let sha_v1: [u8; 32] = Sha256::digest(&mp4_v1).into();
    fs::write(session_dir.join("clip.mp4"), &mp4_v1).expect("write clip");

    let source = StoryFilmSource::ShowFile {
        session_folder: session_dir.clone(),
        path: PathBuf::from("clip.mp4"),
    };
    let key = "0123456789abcdef0123456789abcdef";
    let feed = ready_feed(vec![(key, source)]);

    let mut svc = StoryFilmsNodeService::new(None, Some(tmp.path()));
    let now = Instant::now();

    // Feed Loading -> LOADING; Feed Off -> UNAVAILABLE; unknown key -> NOT_FOUND; face != Unspecified -> NOT_FOUND.
    assert_eq!(
        svc.handle(req(key, 0, Vec::new()), &StoryFeedState::Loading, now)
            .status(),
        StoryFilmStatus::Loading
    );
    assert_eq!(
        svc.handle(req(key, 0, Vec::new()), &StoryFeedState::Off, now).status(),
        StoryFilmStatus::Unavailable
    );
    assert_eq!(
        svc.handle(req("ffffffffffffffffffffffffffffffff", 0, Vec::new()), &feed, now)
            .status(),
        StoryFilmStatus::NotFound
    );
    let mut face_req = req(key, 0, Vec::new());
    face_req.face = StoryFilmFace::Closed as i32;
    assert_eq!(svc.handle(face_req, &feed, now).status(), StoryFilmStatus::NotFound);

    // Fetch chunk 0 (256 KiB) and chunk 1 (tail) and check full SHA-256.
    let c0 = settle(&mut svc, &req(key, 0, Vec::new()), &feed, now);
    assert_eq!(c0.status(), StoryFilmStatus::Ok);
    assert_eq!(c0.mime, STORY_FILM_MIME_MP4);
    assert_eq!((c0.width, c0.height, c0.duration_ms), (1280, 720, 3_200));
    assert_eq!(c0.data.len(), MAX_STORY_FILM_CHUNK_BYTES);
    assert_eq!(c0.sha256, sha_v1);

    let c1 = svc.handle(req(key, c0.data.len() as u64, sha_v1.to_vec()), &feed, now);
    assert_eq!(c1.status(), StoryFilmStatus::Ok);
    assert_eq!(c1.offset, MAX_STORY_FILM_CHUNK_BYTES as u64);
    assert!(c1.data.len() < MAX_STORY_FILM_CHUNK_BYTES);
    let mut assembled = c0.data;
    assembled.extend_from_slice(&c1.data);
    assert_eq!(assembled.len() as u64, c0.total_bytes);
    assert_eq!(assembled, mp4_v1);

    // Wrong offset (>= total_bytes) -> NOT_FOUND.
    assert_eq!(
        svc.handle(req(key, c0.total_bytes, sha_v1.to_vec()), &feed, now)
            .status(),
        StoryFilmStatus::NotFound
    );
    assert_eq!(
        svc.handle(req(key, c0.total_bytes + 128, sha_v1.to_vec()), &feed, now)
            .status(),
        StoryFilmStatus::NotFound
    );

    // Film changes -> request carrying old known_sha256 gets CHANGED; restart at offset 0 succeeds.
    let mp4_v2 = synthetic_mp4(640, 360, 4_096);
    let sha_v2: [u8; 32] = Sha256::digest(&mp4_v2).into();
    fs::write(session_dir.join("clip.mp4"), &mp4_v2).expect("write new clip");
    let part_of_v1 = req(key, MAX_STORY_FILM_CHUNK_BYTES as u64, sha_v1.to_vec());
    assert_eq!(
        svc.handle(req(key, 0, Vec::new()), &feed, now).sha256,
        sha_v1,
        "a fresh copy is not read again"
    );
    let now = now + SHOW_FILE_FRESH;
    assert_eq!(svc.handle(part_of_v1.clone(), &feed, now).status(), StoryFilmStatus::Ok);
    assert_eq!(settle(&mut svc, &req(key, 0, Vec::new()), &feed, now).sha256, sha_v2);
    assert_eq!(svc.handle(part_of_v1, &feed, now).status(), StoryFilmStatus::Changed);
    let restarted = svc.handle(req(key, 0, Vec::new()), &feed, now);
    assert_eq!(restarted.status(), StoryFilmStatus::Ok);
    assert_eq!(restarted.sha256, sha_v2);
    assert_eq!(restarted.data, mp4_v2);

    // Deleting the cache folder is safe: next request reloads from source cleanly.
    fs::remove_dir_all(tmp.path().join("story-films")).expect("delete cache");
    let reloaded = settle(&mut svc, &req(key, 0, Vec::new()), &feed, now);
    assert_eq!(reloaded.status(), StoryFilmStatus::Ok);
    assert_eq!(reloaded.sha256, sha_v2);

    // The home keeps its copy when the agent deletes the file.
    fs::remove_file(session_dir.join("clip.mp4")).expect("delete clip");
    let kept = settle(&mut svc, &req(key, 0, Vec::new()), &feed, now + SHOW_FILE_FRESH);
    assert_eq!((kept.status(), kept.sha256), (StoryFilmStatus::Ok, sha_v2.to_vec()));
}

#[cfg(unix)]
mod pr_fetch {
    use super::*;
    use crate::sync::repo_clone_node::tests::write_executable_script;

    fn http_server(body: Vec<u8>, status_line: &'static str, hits: Arc<AtomicUsize>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let origin = format!("http://{}/", listener.local_addr().expect("addr"));
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                hits.fetch_add(1, Ordering::AcqRel);
                let reader = BufReader::new(stream.try_clone().expect("clone"));
                let _ = reader
                    .lines()
                    .map_while(Result::ok)
                    .take_while(|line| !line.is_empty())
                    .count();
                let resp = format!("{status_line}\r\nContent-Length: {}\r\n\r\n", body.len());
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.write_all(&body);
            }
        });
        origin
    }

    #[test]
    fn sync_story_films_node_fetches_pr_gif_and_rejects_still_gif() {
        let tmp = TempDir::new().expect("tempdir");
        let hits = Arc::new(AtomicUsize::new(0));
        let gif = synthetic_gif(320, 240, &[10, 20]);
        let origin = http_server(gif.clone(), "HTTP/1.1 200 OK", Arc::clone(&hits));
        let html = format!("<img src=\"{origin}demo.gif?jwt=secret-1\">");
        let json_out = serde_json::json!({
            "data": { "repository": { "pullRequest": { "bodyHTML": html } } }
        })
        .to_string();
        let gh = write_executable_script(tmp.path(), "gh", &format!("#!/bin/sh\nprintf '%s' '{json_out}'\n"));

        let key = "11111111111111111111111111111111";
        let feed = ready_feed(vec![(
            key,
            StoryFilmSource::PullRequest {
                repository: "example/board".into(),
                number: 77,
            },
        )]);
        let mut svc = StoryFilmsNodeService::with_cache_and_origins(
            Some(gh),
            Some(StoryFilmCache::under_horizon_root(tmp.path())),
            vec![origin],
        );
        // Zero downloads before a device asks.
        assert_eq!(hits.load(Ordering::Acquire), 0);

        let reply = settle(&mut svc, &req(key, 0, Vec::new()), &feed, Instant::now());
        assert_eq!(reply.status(), StoryFilmStatus::Ok);
        assert_eq!(reply.mime, STORY_FILM_MIME_GIF);
        assert_eq!((reply.width, reply.height, reply.duration_ms), (320, 240, 300));
        assert_eq!(reply.data, gif);
        assert_eq!(hits.load(Ordering::Acquire), 1);

        // Still 1-frame GIF returns UNSUPPORTED.
        let still = synthetic_gif(320, 240, &[10]);
        let still_origin = http_server(still, "HTTP/1.1 200 OK", Arc::new(AtomicUsize::new(0)));
        let still_html = format!("<img src=\"{still_origin}still.gif?jwt=secret-2\">");
        let still_json = serde_json::json!({
            "data": { "repository": { "pullRequest": { "bodyHTML": still_html } } }
        })
        .to_string();
        let still_gh = write_executable_script(
            tmp.path(),
            "gh-still",
            &format!("#!/bin/sh\nprintf '%s' '{still_json}'\n"),
        );
        let mut still_svc = StoryFilmsNodeService::with_cache_and_origins(
            Some(still_gh),
            Some(StoryFilmCache::under_horizon_root(tmp.path())),
            vec![still_origin],
        );
        let still_reply = settle(&mut still_svc, &req(key, 0, Vec::new()), &feed, Instant::now());
        assert_eq!(still_reply.status(), StoryFilmStatus::Unsupported);
    }

    /// A stand-in `gh` that renders the description in `html`, and fails when that file is not there.
    fn gh_rendering(dir: &Path) -> PathBuf {
        let html = dir.join("html").display().to_string();
        let script = format!(
            "#!/bin/sh\n[ -f '{html}' ] || exit 1\nprintf '{{\"data\":{{\"repository\":{{\"pullRequest\":{{\"bodyHTML\":\"%s\"}}}}}}}}' \"$(cat '{html}')\"\n"
        );
        write_executable_script(dir, "gh", &script)
    }

    #[test]
    fn sync_story_films_node_gets_the_new_film_of_a_changed_pull_request() {
        let tmp = TempDir::new().expect("tempdir");
        let (old_hits, new_hits) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (old, new) = (synthetic_gif(320, 240, &[10, 20]), synthetic_gif(640, 480, &[10, 20]));
        let old_origin = http_server(old.clone(), "HTTP/1.1 200 OK", Arc::clone(&old_hits));
        let new_origin = http_server(new.clone(), "HTTP/1.1 200 OK", Arc::clone(&new_hits));
        let describe = |address: &str| {
            fs::write(
                tmp.path().join("html"),
                format!("<img src='{address}'>").replace('\'', "\\\""),
            )
            .expect("html");
        };
        let key = "22222222222222222222222222222222";
        let feed_at = |updated_ms| {
            let source = StoryFilmSource::PullRequest {
                repository: "Example/board".into(),
                number: 7,
            };
            let meta = StoryPrSnapshotMeta {
                updated_ms,
                has_picture: MediaPresence::Yes,
                has_film: MediaPresence::Yes,
            };
            feed_with_versions(
                vec![(key, source)],
                HashMap::from([(("example/board".into(), 7), meta)]),
            )
        };
        let mut svc = StoryFilmsNodeService::with_cache_and_origins(
            Some(gh_rendering(tmp.path())),
            Some(StoryFilmCache::under_horizon_root(tmp.path())),
            vec![old_origin.clone(), new_origin.clone()],
        );
        let now = Instant::now();
        let first = req(key, 0, Vec::new());

        describe(&format!("{old_origin}1/2-old.gif?jwt=first"));
        assert_eq!(settle(&mut svc, &first, &feed_at(1), now).data, old);

        // A comment changes the update time and the signature, but not the film.
        describe(&format!("{old_origin}1/2-old.gif?jwt=second"));
        assert_eq!(settle(&mut svc, &first, &feed_at(2), now).data, old);
        assert_eq!(
            old_hits.load(Ordering::Acquire),
            1,
            "the same film is not downloaded again"
        );

        // The device does not get the old film while the home looks for a new one.
        describe(&format!("{new_origin}1/3-new.gif?jwt=third"));
        assert_eq!(
            svc.handle(first.clone(), &feed_at(3), now).status(),
            StoryFilmStatus::Loading
        );
        assert_eq!(settle(&mut svc, &first, &feed_at(3), now).data, new);

        // The kept film stays when GitHub does not answer, and the home asks again after the cooldown.
        fs::remove_file(tmp.path().join("html")).expect("remove html");
        assert_eq!(settle(&mut svc, &first, &feed_at(4), now).data, new);
        assert_eq!(svc.handle(first.clone(), &feed_at(4), now).data, new);
        assert!(!svc.has_active_jobs());
        assert_eq!(
            svc.handle(first, &feed_at(4), now + FAILED_COOLDOWN).status(),
            StoryFilmStatus::Loading
        );
        assert_eq!(new_hits.load(Ordering::Acquire), 1);
    }

    #[test]
    fn sync_story_films_node_tries_the_next_file_after_a_still_gif() {
        let tmp = TempDir::new().expect("tempdir");
        let (still_hits, film_hits) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let film = synthetic_mp4(640, 360, 64);
        let still_origin = http_server(
            synthetic_gif(320, 240, &[10]),
            "HTTP/1.1 200 OK",
            Arc::clone(&still_hits),
        );
        let film_origin = http_server(film.clone(), "HTTP/1.1 200 OK", Arc::clone(&film_hits));
        let gone_origin = http_server(Vec::new(), "HTTP/1.1 503 Unavailable", Arc::new(AtomicUsize::new(0)));
        let describe = |html: &str| fs::write(tmp.path().join("html"), html.replace('\'', "\\\"")).expect("html");
        let service = || {
            StoryFilmsNodeService::with_cache_and_origins(
                Some(gh_rendering(tmp.path())),
                Some(StoryFilmCache::under_horizon_root(tmp.path())),
                vec![still_origin.clone(), film_origin.clone(), gone_origin.clone()],
            )
        };
        let key = "33333333333333333333333333333333";
        let feed = ready_feed(vec![(
            key,
            StoryFilmSource::PullRequest {
                repository: "example/board".into(),
                number: 8,
            },
        )]);
        let ask = req(key, 0, Vec::new());

        describe(&format!(
            "<img src='{still_origin}1/shot.gif?jwt=a'><video src='{film_origin}1/clip.mp4?jwt=b'></video>"
        ));
        let reply = settle(&mut service(), &ask, &feed, Instant::now());
        assert_eq!(reply.status(), StoryFilmStatus::Ok);
        assert_eq!((reply.mime.as_str(), reply.data), (STORY_FILM_MIME_MP4, film));
        assert_eq!(
            (still_hits.load(Ordering::Acquire), film_hits.load(Ordering::Acquire)),
            (1, 1)
        );

        // A file that GitHub does not give now can be the film, so a later file does not take its place.
        describe(&format!(
            "<video src='{gone_origin}1/new.mp4?jwt=a'></video><video src='{film_origin}1/clip.mp4?jwt=b'></video>"
        ));
        let reply = settle(&mut service(), &ask, &feed, Instant::now());
        assert_eq!(reply.status(), StoryFilmStatus::Unavailable);
        assert_eq!(film_hits.load(Ordering::Acquire), 1);
    }

    #[test]
    fn sync_story_films_node_caps_concurrent_jobs() {
        let tmp = TempDir::new().expect("tempdir");
        // Concurrency cap: at most MAX_FILM_JOBS (2) concurrent jobs run at once.
        let started = Arc::new(AtomicUsize::new(0));
        let release = Arc::new(Mutex::new(()));
        let held = release.lock().expect("lock");
        let gate_listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let gate_origin = format!("http://{}/", gate_listener.local_addr().expect("addr"));
        let started_bg = Arc::clone(&started);
        let release_bg = Arc::clone(&release);
        std::thread::spawn(move || {
            for stream in gate_listener.incoming() {
                let Ok(mut stream) = stream else { return };
                started_bg.fetch_add(1, Ordering::AcqRel);
                let rel = Arc::clone(&release_bg);
                std::thread::spawn(move || {
                    let _g = rel.lock().expect("wait release");
                    let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
                });
            }
        });
        let gate_html = format!("<video src=\"{gate_origin}clip.mp4?jwt=s\"></video>");
        let gate_json = serde_json::json!({
            "data": { "repository": { "pullRequest": { "bodyHTML": gate_html } } }
        })
        .to_string();
        let gate_gh = write_executable_script(
            tmp.path(),
            "gh-gate",
            &format!("#!/bin/sh\nprintf '%s' '{gate_json}'\n"),
        );
        let mut gate_svc = StoryFilmsNodeService::with_cache_and_origins(
            Some(gate_gh),
            Some(StoryFilmCache::under_horizon_root(tmp.path())),
            vec![gate_origin],
        );
        let feed3 = ready_feed(vec![
            (
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                StoryFilmSource::PullRequest {
                    repository: "example/board".into(),
                    number: 1,
                },
            ),
            (
                "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                StoryFilmSource::PullRequest {
                    repository: "example/board".into(),
                    number: 2,
                },
            ),
            (
                "cccccccccccccccccccccccccccccccc",
                StoryFilmSource::PullRequest {
                    repository: "example/board".into(),
                    number: 3,
                },
            ),
        ]);
        let now = Instant::now();
        assert_eq!(
            gate_svc
                .handle(req("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", 0, Vec::new()), &feed3, now)
                .status(),
            StoryFilmStatus::Loading
        );
        assert_eq!(
            gate_svc
                .handle(req("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", 0, Vec::new()), &feed3, now)
                .status(),
            StoryFilmStatus::Loading
        );
        assert_eq!(
            gate_svc
                .handle(req("cccccccccccccccccccccccccccccccc", 0, Vec::new()), &feed3, now)
                .status(),
            StoryFilmStatus::Loading
        );
        assert_eq!(gate_svc.jobs.len(), MAX_FILM_JOBS);
        drop(held);
    }

    #[test]
    fn sync_story_films_node_falls_back_to_pr_when_show_file_missing_outside_or_symlink() {
        let tmp = TempDir::new().expect("tempdir");
        let session_dir = tmp.path().join("session");
        let outside_dir = tmp.path().join("outside");
        fs::create_dir_all(&session_dir).expect("mkdir session");
        fs::create_dir_all(&outside_dir).expect("mkdir outside");

        let outside_mp4 = synthetic_mp4(640, 480, 1_024);
        let outside_file = outside_dir.join("secret.mp4");
        fs::write(&outside_file, &outside_mp4).expect("write outside");
        let link_file = session_dir.join("link.mp4");
        std::os::unix::fs::symlink(&outside_file, &link_file).expect("symlink");

        let pr_gif = synthetic_gif(320, 240, &[10, 20]);
        let hits = Arc::new(AtomicUsize::new(0));
        let origin = http_server(pr_gif.clone(), "HTTP/1.1 200 OK", Arc::clone(&hits));
        let html = format!("<img src=\"{origin}fallback.gif?jwt=secret-fb\">");
        let json_out = serde_json::json!({
            "data": { "repository": { "pullRequest": { "bodyHTML": html } } }
        })
        .to_string();
        let gh = write_executable_script(tmp.path(), "gh-fb", &format!("#!/bin/sh\nprintf '%s' '{json_out}'\n"));

        let fallback = StoryFilmSource::PullRequest {
            repository: "example/board".into(),
            number: 88,
        };
        let make_feed = |key: &str, path: PathBuf| {
            let mut film_sources = HashMap::new();
            let mut film_fallbacks = HashMap::new();
            film_sources.insert(
                key.to_owned(),
                StoryFilmSource::ShowFile {
                    session_folder: session_dir.clone(),
                    path,
                },
            );
            film_fallbacks.insert(key.to_owned(), fallback.clone());
            StoryFeedState::Ready(Arc::new(StorySnapshot {
                revision: 1,
                rows: Vec::new(),
                loose: Vec::new(),
                film_sources,
                film_fallbacks,
                story_prs: HashMap::new(),
            }))
        };

        let mut svc = StoryFilmsNodeService::with_cache_and_origins(
            Some(gh),
            Some(StoryFilmCache::under_horizon_root(tmp.path())),
            vec![origin],
        );
        let now = Instant::now();

        fs::write(session_dir.join("notes.txt"), "no film").expect("write notes");
        // Missing file, outside path, symlink, and a file that is no film all fall back to the pull request film.
        for (key, bad_path) in [
            ("11111111111111111111111111111111", PathBuf::from("missing.mp4")),
            (
                "22222222222222222222222222222222",
                PathBuf::from("../outside/secret.mp4"),
            ),
            ("33333333333333333333333333333333", PathBuf::from("link.mp4")),
            ("55555555555555555555555555555555", PathBuf::from("notes.txt")),
        ] {
            let feed = make_feed(key, bad_path);
            let reply = settle(&mut svc, &req(key, 0, Vec::new()), &feed, now);
            assert_eq!(reply.status(), StoryFilmStatus::Ok);
            assert_eq!(reply.mime, STORY_FILM_MIME_GIF);
            assert_eq!(reply.data, pr_gif);
        }

        // Valid show file inside session folder wins without hitting GitHub again.
        let hits_before = hits.load(Ordering::Acquire);
        let local_mp4 = synthetic_mp4(800, 600, 2_048);
        fs::write(session_dir.join("good.mp4"), &local_mp4).expect("write local");
        let good_key = "44444444444444444444444444444444";
        let good_feed = make_feed(good_key, PathBuf::from("good.mp4"));
        let good_reply = settle(&mut svc, &req(good_key, 0, Vec::new()), &good_feed, now);
        assert_eq!(good_reply.status(), StoryFilmStatus::Ok);
        assert_eq!(good_reply.mime, STORY_FILM_MIME_MP4);
        assert_eq!(good_reply.data, local_mp4);
        assert_eq!(hits.load(Ordering::Acquire), hits_before);
    }
}
