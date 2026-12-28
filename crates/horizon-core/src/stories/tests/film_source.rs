use std::fs;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::PathBuf;

use horizon_sync_protocol::MAX_STORY_FILM_BYTES;
use sha2::{Digest as _, Sha256};
use tempfile::TempDir;

use super::super::film_media::{FilmInspectError, FilmKind};
use super::super::film_source::{
    ShowFileError, ShowFileInspectError, StoryFilmSource, copy_show_film, current_user_uid, open_show_file,
    select_piece_film_source,
};
use super::film_media::synthetic_mp4;

#[test]
fn piece_film_source_prefers_show_file_over_pull_request_over_none() {
    let show = (PathBuf::from("/example/board"), PathBuf::from("demo.mp4"));
    let pr = ("example/board".to_owned(), 42u64);

    assert_eq!(
        select_piece_film_source(Some(show.clone()), Some(pr.clone())),
        Some(StoryFilmSource::ShowFile {
            session_folder: show.0,
            path: show.1,
        })
    );
    assert_eq!(
        select_piece_film_source(None, Some(pr)),
        Some(StoryFilmSource::PullRequest {
            repository: "example/board".to_owned(),
            number: 42,
        })
    );
    assert_eq!(select_piece_film_source(None, None), None);
}

#[test]
fn show_file_accepts_regular_file_in_session_folder_and_identifies_bytes_not_name() {
    let tmp = TempDir::new().expect("tempdir");
    let session_dir = tmp.path().join("session");
    let sub = session_dir.join("out");
    fs::create_dir_all(&sub).expect("mkdir");

    // Name is `film.gif`, bytes are valid MP4 -> detected as MP4 (`video/mp4`).
    let mp4 = synthetic_mp4(800, 600, 1_000, 2_000);
    let file_path = sub.join("film.gif");
    fs::write(&file_path, &mp4).expect("write");

    let uid = current_user_uid();
    let mut copy = tempfile::tempfile().expect("copy");
    let (metadata, sha256) =
        copy_show_film(&session_dir, &PathBuf::from("out/film.gif"), uid, &mut copy).expect("a film");
    assert_eq!(metadata.kind, FilmKind::Mp4);
    assert_eq!((metadata.width, metadata.height), (800, 600));
    assert_eq!(metadata.duration_ms, 2_000);
    assert_eq!(metadata.total_bytes, mp4.len() as u64);
    assert_eq!(sha256, <[u8; 32]>::from(Sha256::digest(&mp4)));
    let mut copied = Vec::new();
    copy.seek(SeekFrom::Start(0)).expect("rewind");
    copy.read_to_end(&mut copied).expect("read copy");
    assert_eq!(copied, mp4);
}

#[test]
fn show_file_copy_stops_after_the_largest_film() {
    let tmp = TempDir::new().expect("tempdir");
    let file = fs::File::create(tmp.path().join("long.mp4")).expect("create");
    file.set_len(MAX_STORY_FILM_BYTES * 4).expect("size");
    let mut copy = tempfile::tempfile().expect("copy");
    assert!(matches!(
        copy_show_film(tmp.path(), &PathBuf::from("long.mp4"), current_user_uid(), &mut copy),
        Err(ShowFileInspectError::Inspect(FilmInspectError::TooLarge))
    ));
    assert_eq!(copy.metadata().expect("metadata").len(), MAX_STORY_FILM_BYTES + 1);
}

#[test]
fn show_file_refuses_escape_symlinks_directories_and_wrong_user() {
    let tmp = TempDir::new().expect("tempdir");
    let session_dir = tmp.path().join("session");
    let outside_dir = tmp.path().join("outside");
    fs::create_dir_all(session_dir.join("sub")).expect("mkdir session");
    fs::create_dir_all(&outside_dir).expect("mkdir outside");

    let inside_file = session_dir.join("sub/clip.mp4");
    let outside_file = outside_dir.join("secret.mp4");
    fs::write(&inside_file, synthetic_mp4(320, 240, 1_000, 1_000)).expect("write inside");
    fs::write(&outside_file, synthetic_mp4(320, 240, 1_000, 1_000)).expect("write outside");

    let uid = current_user_uid();

    // Traversal and outside absolute path are refused.
    assert!(matches!(
        open_show_file(&session_dir, &PathBuf::from("../outside/secret.mp4"), uid),
        Err(ShowFileError::OutsideSessionFolder)
    ));
    assert!(matches!(
        open_show_file(&session_dir, &outside_file, uid),
        Err(ShowFileError::OutsideSessionFolder)
    ));
    // Directory is refused.
    assert!(matches!(
        open_show_file(&session_dir, &PathBuf::from("sub"), uid),
        Err(ShowFileError::NotRegularFile)
    ));

    // Wrong user UID is refused on Unix.
    #[cfg(unix)]
    {
        let wrong_uid = uid.wrapping_add(1);
        assert!(matches!(
            open_show_file(&session_dir, &PathBuf::from("sub/clip.mp4"), wrong_uid),
            Err(ShowFileError::WrongUser)
        ));

        // Symlink to inside file is refused.
        let sym_inside = session_dir.join("link-inside.mp4");
        std::os::unix::fs::symlink(&inside_file, &sym_inside).expect("sym inside");
        assert!(matches!(
            open_show_file(&session_dir, &PathBuf::from("link-inside.mp4"), uid),
            Err(ShowFileError::Symlink)
        ));

        // Symlink to outside file is refused.
        let sym_outside = session_dir.join("link-outside.mp4");
        std::os::unix::fs::symlink(&outside_file, &sym_outside).expect("sym outside");
        assert!(matches!(
            open_show_file(&session_dir, &PathBuf::from("link-outside.mp4"), uid),
            Err(ShowFileError::Symlink)
        ));

        // Symlinked intermediate directory is refused.
        let sym_dir = session_dir.join("link-dir");
        std::os::unix::fs::symlink(session_dir.join("sub"), &sym_dir).expect("sym dir");
        assert!(matches!(
            open_show_file(&session_dir, &PathBuf::from("link-dir/clip.mp4"), uid),
            Err(ShowFileError::Symlink)
        ));
    }
}
