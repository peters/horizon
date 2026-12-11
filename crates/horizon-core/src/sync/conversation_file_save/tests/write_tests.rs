use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::{MetadataExt as _, symlink};
use std::path::Path;
use std::time::{Duration, SystemTime};

use tempfile::tempdir;
use uuid::Uuid;

use super::super::write::{
    CommitError, MAX_STALE_PART_SCAN_ENTRIES, PartFileWriter, STALE_PART_MAX_AGE, is_part_file_name,
};

fn list_part_files(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .expect("read_dir")
        .filter_map(Result::ok)
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| is_part_file_name(name))
        .collect()
}

#[test]
fn conversation_file_save_write_lands_with_0600_and_creates_missing_folder_0700() {
    let tmp = tempdir().expect("tempdir");
    let target = tmp.path().join("Downloads").join("Horizon");
    let now = SystemTime::now();

    let mut writer = PartFileWriter::start(target.clone(), now).expect("start");
    writer.write_chunk(b"hello ").expect("chunk 1");
    writer.write_chunk(b"world").expect("chunk 2");
    let saved = writer.finish_and_commit(11, "report.txt").expect("commit");

    assert_eq!(saved, target.join("report.txt"));
    assert_eq!(fs::read(&saved).expect("read"), b"hello world");
    assert_eq!(fs::metadata(&saved).expect("meta").mode() & 0o777, 0o600);
    assert_eq!(fs::metadata(&target).expect("dir meta").mode() & 0o777, 0o700);
    assert!(list_part_files(&target).is_empty());
}

#[test]
fn conversation_file_save_write_collision_uses_numbered_name_and_never_replaces_existing_entries() {
    let tmp = tempdir().expect("tempdir");
    let target = tmp.path().join("Horizon");
    let now = SystemTime::now();

    // First save lands as report.txt.
    let mut w1 = PartFileWriter::start(target.clone(), now).expect("w1");
    w1.write_chunk(b"first").expect("write");
    let p1 = w1.finish_and_commit(5, "report.txt").expect("commit 1");
    assert_eq!(p1, target.join("report.txt"));

    // Second save lands as report (2).txt and leaves report.txt unchanged.
    let mut w2 = PartFileWriter::start(target.clone(), now).expect("w2");
    w2.write_chunk(b"second").expect("write");
    let p2 = w2.finish_and_commit(6, "report.txt").expect("commit 2");
    assert_eq!(p2, target.join("report (2).txt"));
    assert_eq!(fs::read(&p1).expect("read p1"), b"first");
    assert_eq!(fs::read(&p2).expect("read p2"), b"second");

    // Pre-place a symlink (pointing to a sentinel file) at report (3).txt
    // and a directory at report (4).txt; neither may be replaced.
    let sentinel = tmp.path().join("sentinel.txt");
    fs::write(&sentinel, b"untouched").expect("sentinel");
    let sym_path = target.join("report (3).txt");
    symlink(&sentinel, &sym_path).expect("symlink");
    let dir_path = target.join("report (4).txt");
    fs::create_dir(&dir_path).expect("mkdir");

    let mut w3 = PartFileWriter::start(target.clone(), now).expect("w3");
    w3.write_chunk(b"third").expect("write");
    let p3 = w3.finish_and_commit(5, "report.txt").expect("commit 3");
    assert_eq!(p3, target.join("report (5).txt"));
    assert_eq!(fs::read(&sentinel).expect("sentinel intact"), b"untouched");
    assert!(fs::symlink_metadata(&sym_path).expect("sym").file_type().is_symlink());
    assert!(fs::symlink_metadata(&dir_path).expect("dir").file_type().is_dir());
    assert!(list_part_files(&target).is_empty());
}

#[test]
fn conversation_file_save_write_removes_part_file_on_drop_and_on_size_mismatch() {
    let tmp = tempdir().expect("tempdir");
    let target = tmp.path().join("Horizon");
    let now = SystemTime::now();

    // Uncommitted drop removes the part file.
    let part_path = {
        let mut writer = PartFileWriter::start(target.clone(), now).expect("start");
        writer.write_chunk(b"partial").expect("write");
        let path = target.join(writer.part_name());
        assert!(path.exists());
        path
    };
    assert!(!part_path.exists());
    assert!(list_part_files(&target).is_empty());

    // Size mismatch removes the part file and creates no final file.
    let mut writer = PartFileWriter::start(target.clone(), now).expect("start");
    writer.write_chunk(b"short").expect("write");
    let err = writer.finish_and_commit(100, "short.bin").expect_err("mismatch");
    assert_eq!(err, CommitError::SizeMismatch);
    assert!(!target.join("short.bin").exists());
    assert!(list_part_files(&target).is_empty());
}

#[test]
fn conversation_file_save_write_prunes_only_old_regular_part_files() {
    let tmp = tempdir().expect("tempdir");
    let target = tmp.path().join("Horizon");
    fs::create_dir_all(&target).expect("mkdir");

    let stale_name = format!(".horizon-{}.part", Uuid::new_v4());
    let fresh_name = format!(".horizon-{}.part", Uuid::new_v4());
    let sym_name = format!(".horizon-{}.part", Uuid::new_v4());
    let dir_name = format!(".horizon-{}.part", Uuid::new_v4());

    let stale_path = target.join(&stale_name);
    let fresh_path = target.join(&fresh_name);
    let sym_path = target.join(&sym_name);
    let dir_path = target.join(&dir_name);
    let outside = tmp.path().join("outside.txt");

    fs::write(&stale_path, b"old").expect("stale");
    fs::write(&fresh_path, b"new").expect("fresh");
    fs::write(&outside, b"keep").expect("outside");
    symlink(&outside, &sym_path).expect("sym");
    fs::create_dir(&dir_path).expect("dir");

    // Advance injected `now` by 25 hours for the stale check, while keeping fresh_path's mtime
    // at current time? Instead, pass `now` = SystemTime::now() + 25h for stale, or set mtime:
    // Better: use `now` = future(25h) for stale_path by testing two saves:
    // Create stale_path, set its mtime to 2 days ago? Wait: std::fs::File::set_modified is stable in Rust 1.75+!
    let now = SystemTime::now();
    let old_time = now - STALE_PART_MAX_AGE - Duration::from_hours(2);
    let fresh_time = now - Duration::from_hours(1);
    fs::OpenOptions::new()
        .write(true)
        .open(&stale_path)
        .expect("open stale")
        .set_modified(old_time)
        .expect("set_modified stale");
    fs::OpenOptions::new()
        .write(true)
        .open(&fresh_path)
        .expect("open fresh")
        .set_modified(fresh_time)
        .expect("set_modified fresh");

    let writer = PartFileWriter::start(target.clone(), now).expect("start");
    drop(writer);

    assert!(!stale_path.exists(), "stale regular part file must be removed");
    assert!(fresh_path.exists(), "newer part file must remain");
    assert!(
        fs::symlink_metadata(&sym_path).expect("sym").file_type().is_symlink(),
        "symlink matching part pattern must remain"
    );
    assert_eq!(fs::read(&outside).expect("outside"), b"keep");
    assert!(dir_path.is_dir(), "directory matching part pattern must remain");
}

#[test]
fn conversation_file_save_write_stale_cleanup_caps_directory_scan_at_64_entries() {
    let tmp = tempdir().expect("tempdir");
    let target = tmp.path().join("Horizon");
    fs::create_dir_all(&target).expect("mkdir");

    let now = SystemTime::now();
    let old_time = now - STALE_PART_MAX_AGE - Duration::from_hours(2);
    let total = MAX_STALE_PART_SCAN_ENTRIES + 20;
    for _ in 0..total {
        let p = target.join(format!(".horizon-{}.part", Uuid::new_v4()));
        let f = fs::File::create(&p).expect("create");
        f.set_modified(old_time).expect("set_modified");
    }

    let writer = PartFileWriter::start(target.clone(), now).expect("start");
    drop(writer);

    let remaining = list_part_files(&target).len();
    assert_eq!(
        remaining,
        total - MAX_STALE_PART_SCAN_ENTRIES,
        "at most 64 entries may be inspected per save start"
    );
}

#[test]
fn conversation_file_save_write_refuses_symlink_target_folder_and_uncreatable_folder() {
    let tmp = tempdir().expect("tempdir");
    let real_dir = tmp.path().join("real");
    fs::create_dir(&real_dir).expect("mkdir");
    let sym_dir = tmp.path().join("Horizon");
    symlink(&real_dir, &sym_dir).expect("symlink dir");

    let err = PartFileWriter::start(sym_dir, SystemTime::now())
        .err()
        .expect("refuse symlink");
    assert_ne!(err, ErrorKind::AlreadyExists);
    assert!(list_part_files(&real_dir).is_empty());

    // Parent path is a regular file so the target folder cannot be created.
    let blocker = tmp.path().join("plain-file");
    fs::write(&blocker, b"x").expect("write blocker");
    let impossible = blocker.join("Horizon");
    let err = PartFileWriter::start(impossible, SystemTime::now())
        .err()
        .expect("fail uncreatable");
    assert!(
        matches!(
            err,
            ErrorKind::NotADirectory | ErrorKind::AlreadyExists | ErrorKind::PermissionDenied
        ),
        "unexpected error kind: {err:?}"
    );
}
