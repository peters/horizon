use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use tempfile::TempDir;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

use super::*;
use crate::stories::film_media::{FilmInspectError, FilmKind};

fn mp4_box(kind: [u8; 4], payload: &[u8]) -> Vec<u8> {
    let size = u32::try_from(8 + payload.len()).expect("size");
    let mut out = Vec::with_capacity(8 + payload.len());
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(&kind);
    out.extend_from_slice(payload);
    out
}

fn valid_mp4() -> Vec<u8> {
    let mut mvhd = vec![0u8; 96];
    mvhd[12..16].copy_from_slice(&1_000u32.to_be_bytes());
    mvhd[16..20].copy_from_slice(&2_000u32.to_be_bytes());
    let mut tkhd = vec![0u8; 84];
    tkhd[40..44].copy_from_slice(&0x0001_0000_i32.to_be_bytes());
    tkhd[56..60].copy_from_slice(&0x0001_0000_i32.to_be_bytes());
    tkhd[76..80].copy_from_slice(&(640u32 << 16).to_be_bytes());
    tkhd[80..84].copy_from_slice(&(360u32 << 16).to_be_bytes());
    [
        mp4_box(*b"ftyp", b"isom\x00\x00\x02\x00"),
        mp4_box(
            *b"moov",
            &[mp4_box(*b"mvhd", &mvhd), mp4_box(*b"trak", &mp4_box(*b"tkhd", &tkhd))].concat(),
        ),
    ]
    .concat()
}

fn spawn_one_shot_http(response: Vec<u8>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let origin = format!("http://{}/", listener.local_addr().expect("addr"));
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let reader = BufReader::new(stream.try_clone().expect("clone"));
            let _ = reader
                .lines()
                .map_while(Result::ok)
                .take_while(|line| !line.is_empty())
                .count();
            let _ = stream.write_all(&response);
        }
    });
    origin
}

#[test]
fn film_address_extracts_video_gif_img_and_links_only_from_allowed_origin() {
    let origins = [GITHUB_MEDIA_ORIGIN];

    // Skips static PNG img and picks <video src> from allowed origin.
    let video_url = "https://private-user-images.githubusercontent.com/1/clip.mp4?jwt=secret&amp;v=1";
    let html = format!(
        "<img src=\"https://private-user-images.githubusercontent.com/1/shot.png?jwt=a\">\
         <video src=\"{video_url}\" data-canonical-src=\"https://evil.example/a.mp4\"></video>"
    );
    assert_eq!(
        film_addresses(&html, &origins),
        ["https://private-user-images.githubusercontent.com/1/clip.mp4?jwt=secret&v=1"]
    );

    // Picks <img src="...gif"> from allowed origin.
    let gif_html = "<img alt=\"demo\" src=\"https://private-user-images.githubusercontent.com/1/demo.gif?jwt=x\">";
    assert_eq!(
        film_addresses(gif_html, &origins),
        ["https://private-user-images.githubusercontent.com/1/demo.gif?jwt=x"]
    );

    // Picks <a href="...mp4"> link from allowed origin.
    let link_html = "<a href=\"https://private-user-images.githubusercontent.com/1/clip.mp4?jwt=x\">clip</a>";
    assert_eq!(
        film_addresses(link_html, &origins),
        ["https://private-user-images.githubusercontent.com/1/clip.mp4?jwt=x"]
    );

    // Refuses foreign hosts, wrong scheme, lookalike host, credentialed host, and data-canonical-src only.
    for bad_html in [
        "<video src=\"https://evil.example/clip.mp4\"></video>",
        "<video src=\"http://private-user-images.githubusercontent.com/1/clip.mp4\"></video>",
        "<video src=\"https://private-user-images.githubusercontent.com.evil.example/1/clip.mp4\"></video>",
        "<video src=\"https://private-user-images.githubusercontent.com@evil.example/1/clip.mp4\"></video>",
        "<img src=\"https://evil.example/demo.gif\">",
        "<video data-canonical-src=\"https://private-user-images.githubusercontent.com/1/clip.mp4\"></video>",
    ] {
        assert!(film_addresses(bad_html, &origins).is_empty(), "{bad_html}");
    }

    assert!(has_markdown_film(
        "https://github.com/user-attachments/assets/01234567-89ab-cdef-0123-456789abcdef"
    ));
    assert!(has_markdown_film(
        "<video src=\"https://github.com/user-attachments/assets/01234567\"></video>"
    ));
    assert!(!has_markdown_film("Plain text with https://example.com/clip.mp4"));
}

#[test]
fn film_addresses_come_in_document_order_once_for_each_file_and_at_most_four() {
    let file = |name: &str| format!("{GITHUB_MEDIA_ORIGIN}1/{name}");
    let html = format!(
        "<a href=\"{0}?jwt=a\"><img src=\"{0}?jwt=b\"></a><video src=\"{1}?jwt=c\"></video>",
        file("still.gif"),
        file("clip.mp4"),
    );
    assert_eq!(
        film_addresses(&html, &[GITHUB_MEDIA_ORIGIN]),
        [
            format!("{}?jwt=a", file("still.gif")),
            format!("{}?jwt=c", file("clip.mp4"))
        ]
    );

    let many: Vec<String> = (0..MAX_FILM_ADDRESSES + 2)
        .map(|n| format!("<img src=\"{}\">", file(&format!("{n}.gif"))))
        .collect();
    let found = film_addresses(&many.concat(), &[GITHUB_MEDIA_ORIGIN]);
    assert_eq!(found.len(), MAX_FILM_ADDRESSES);
    assert_eq!(found[0], file("0.gif"));
}

fn capture_logs(f: impl FnOnce()) -> String {
    struct Rec(String);
    impl Visit for Rec {
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            use std::fmt::Write as _;
            let _ = write!(self.0, "{}={value:?} ", field.name());
        }
        fn record_str(&mut self, field: &Field, value: &str) {
            use std::fmt::Write as _;
            let _ = write!(self.0, "{}={value} ", field.name());
        }
    }
    struct Cap(Arc<Mutex<String>>);
    impl Subscriber for Cap {
        fn enabled(&self, _: &Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &Attributes<'_>) -> Id {
            Id::from_u64(1)
        }
        fn record(&self, _: &Id, _: &Record<'_>) {}
        fn record_follows_from(&self, _: &Id, _: &Id) {}
        fn event(&self, event: &Event<'_>) {
            let mut rec = Rec(String::new());
            event.record(&mut rec);
            self.0.lock().expect("lock").push_str(&rec.0);
        }
        fn enter(&self, _: &Id) {}
        fn exit(&self, _: &Id) {}
    }
    let out = Arc::new(Mutex::new(String::new()));
    let _guard = tracing::subscriber::set_default(Cap(Arc::clone(&out)));
    f();
    out.lock().expect("lock").clone()
}

#[test]
fn download_film_detects_mp4_bytes_under_gif_name_refuses_redirects_and_never_logs_address() {
    let logged = capture_logs(|| {
        // 1. Name `film.gif` serving valid MP4 bytes -> FilmKind::Mp4 (`video/mp4`).
        let mp4 = valid_mp4();
        let mut ok_resp = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", mp4.len()).into_bytes();
        ok_resp.extend_from_slice(&mp4);
        let origin = spawn_one_shot_http(ok_resp);
        let tmp = TempDir::new().expect("tempdir");
        let mut dest = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(tmp.path().join("out"))
            .expect("open");
        let signed_url = format!("{origin}film.gif?jwt=top-secret-token-123");
        let (meta, _) = download_film_to_file(&signed_url, &[origin.as_str()], Duration::from_secs(5), &mut dest)
            .expect("film.gif with MP4 bytes");
        assert_eq!(meta.kind, FilmKind::Mp4);
        assert_eq!((meta.width, meta.height, meta.duration_ms), (640, 360, 2_000));

        // 2. Redirect to another host is refused and never contains the signed URL.
        let redir_origin = spawn_one_shot_http(
            b"HTTP/1.1 302 Found\r\nLocation: https://other.example/steal.mp4\r\nContent-Length: 0\r\n\r\n".to_vec(),
        );
        let mut redir_dest = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(tmp.path().join("redir"))
            .expect("open");
        let secret_redir = format!("{redir_origin}clip.mp4?jwt=never-leak-redirect");
        let err = download_film_to_file(
            &secret_redir,
            &[redir_origin.as_str()],
            Duration::from_secs(5),
            &mut redir_dest,
        )
        .expect_err("redirect refused");
        assert!(matches!(
            err,
            FilmDownloadError::Download(DescriptionDownloadError::Redirect)
        ));
        let err_msg = format!("{err} {err:?}");
        assert!(
            !err_msg.contains("never-leak-redirect"),
            "URL leaked in error: {err_msg}"
        );

        // 3. Foreign host is rejected before any network call.
        let mut foreign_dest = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(tmp.path().join("foreign"))
            .expect("open");
        let foreign_err = download_film_to_file(
            "https://evil.example/a.mp4?jwt=foreign-secret",
            &[GITHUB_MEDIA_ORIGIN],
            Duration::from_secs(5),
            &mut foreign_dest,
        )
        .expect_err("foreign host refused");
        assert!(matches!(
            foreign_err,
            FilmDownloadError::Download(DescriptionDownloadError::InvalidHost)
        ));

        // 4. Non-MP4/non-GIF bytes return Unsupported.
        let bad_body = b"<!doctype html><html>not a video</html>";
        let mut bad_resp = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", bad_body.len()).into_bytes();
        bad_resp.extend_from_slice(bad_body);
        let bad_origin = spawn_one_shot_http(bad_resp);
        let mut bad_dest = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(tmp.path().join("bad"))
            .expect("open");
        let bad_err = download_film_to_file(
            &format!("{bad_origin}clip.mp4?jwt=never-leak-html"),
            &[bad_origin.as_str()],
            Duration::from_secs(5),
            &mut bad_dest,
        )
        .expect_err("html refused");
        assert!(matches!(
            bad_err,
            FilmDownloadError::Inspect(FilmInspectError::Unsupported)
        ));
    });
    for secret in [
        "top-secret-token-123",
        "never-leak-redirect",
        "foreign-secret",
        "never-leak-html",
    ] {
        assert!(!logged.contains(secret), "secret leaked into log: {logged}");
    }
}
