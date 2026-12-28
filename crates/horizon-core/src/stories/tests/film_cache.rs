use std::fs;
use std::time::{Duration, SystemTime};

use sha2::{Digest as _, Sha256};
use tempfile::TempDir;

use super::super::film_cache::{StoryFilmCache, StoryFilmCacheError, format_sha256_hex, is_valid_sha256_hex};

fn hash_hex(data: &[u8]) -> String {
    let digest: [u8; 32] = Sha256::digest(data).into();
    format_sha256_hex(&digest)
}

#[test]
fn cache_sets_private_modes_writes_atomically_and_reads_chunks() {
    let tmp = TempDir::new().expect("tempdir");
    let mut cache = StoryFilmCache::under_horizon_root(tmp.path());
    let payload: Vec<u8> = (0..1_000u32).map(|i| u8::try_from(i % 251).expect("byte")).collect();
    let hex = hash_hex(&payload);
    assert!(is_valid_sha256_hex(&hex));

    cache.put_bytes(&hex, &payload).expect("put");

    let file_path = cache.root().join(&hex);
    assert!(file_path.exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let dir_mode = fs::metadata(cache.root()).expect("dir meta").permissions().mode() & 0o777;
        let file_mode = fs::metadata(&file_path).expect("file meta").permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        assert_eq!(file_mode, 0o600);
    }

    // No temporary files remain after rename.
    let leftover_temps = fs::read_dir(cache.root())
        .expect("read_dir")
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with(".tmp-"))
        .count();
    assert_eq!(leftover_temps, 0);

    // Read full file in 400-byte chunks including the shorter end chunk.
    let (c0, total0) = cache.read_chunk(&hex, 0, 400).expect("chunk 0").expect("present");
    let (c1, total1) = cache.read_chunk(&hex, 400, 400).expect("chunk 1").expect("present");
    let (c2, total2) = cache.read_chunk(&hex, 800, 400).expect("chunk 2").expect("present");
    assert_eq!((total0, total1, total2), (1_000, 1_000, 1_000));
    assert_eq!([c0, c1, c2].concat(), payload);

    // External deletion is safe and reports Ok(None).
    fs::remove_file(&file_path).expect("delete");
    assert_eq!(cache.read_chunk(&hex, 0, 400).expect("after delete"), None);
}

#[test]
fn cache_evicts_longest_unused_entries_by_count_and_bytes() {
    let tmp = TempDir::new().expect("tempdir");
    // Cap at 2 files and 250 bytes.
    let mut cache = StoryFilmCache::with_limits(tmp.path().join("story-films"), 250, 2);

    let a = vec![0x11; 100];
    let b = vec![0x22; 100];
    let c = vec![0x33; 100];
    let (ha, hb, hc) = (hash_hex(&a), hash_hex(&b), hash_hex(&c));

    cache.put_bytes(&ha, &a).expect("put a");
    cache.put_bytes(&hb, &b).expect("put b");
    // Touch `a` so `b` becomes the longest unused entry.
    let _ = cache.read_chunk(&ha, 0, 10).expect("read a").expect("a present");
    // Adding `c` hits the 2-file and 250-byte limits: `b` must be evicted, `a` and `c` stay.
    cache.put_bytes(&hc, &c).expect("put c");

    assert!(cache.root().join(&ha).exists(), "recently used a must stay");
    assert!(!cache.root().join(&hb).exists(), "longest unused b must be evicted");
    assert!(cache.root().join(&hc).exists(), "newly added c must stay");

    // Adding a 200-byte entry `d` forces byte-based eviction of `a` and `c` (total > 250).
    let d = vec![0x44; 200];
    let hd = hash_hex(&d);
    cache.put_bytes(&hd, &d).expect("put d");
    assert!(!cache.root().join(&ha).exists());
    assert!(!cache.root().join(&hc).exists());
    assert!(cache.root().join(&hd).exists());
}

#[test]
fn cache_rejects_invalid_hashes_and_symlinked_cache_folder() {
    let tmp = TempDir::new().expect("tempdir");
    let mut cache = StoryFilmCache::under_horizon_root(tmp.path());
    for bad in ["", "../escape", "not-hex", &"A".repeat(64), &"0".repeat(63)] {
        assert!(matches!(
            cache.put_bytes(bad, b"x"),
            Err(StoryFilmCacheError::InvalidHash)
        ));
    }

    #[cfg(unix)]
    {
        let real_dir = tmp.path().join("real");
        fs::create_dir(&real_dir).expect("mkdir");
        let link = tmp.path().join("link-films");
        std::os::unix::fs::symlink(&real_dir, &link).expect("symlink");
        let mut sym_cache = StoryFilmCache::with_limits(link, 1024, 10);
        let hex = hash_hex(b"hello");
        assert!(matches!(
            sym_cache.put_bytes(&hex, b"hello"),
            Err(StoryFilmCacheError::UnsafePath(_))
        ));
    }
}

#[test]
fn cache_deletes_only_old_files_of_a_stopped_download() {
    let tmp = TempDir::new().expect("tempdir");
    let mut cache = StoryFilmCache::under_horizon_root(tmp.path());
    let hex = hash_hex(b"film");
    cache.put_bytes(&hex, b"film").expect("put");
    let (old_path, old_file) = cache.begin_temp_file().expect("old file");
    let (new_path, _new_file) = cache.begin_temp_file().expect("new file");
    let hour_ago = SystemTime::now() - Duration::from_hours(1);
    old_file.set_modified(hour_ago).expect("age");
    fs::File::open(cache.root().join(&hex))
        .and_then(|file| file.set_modified(hour_ago))
        .expect("age of the film");

    cache.remove_abandoned_temp_files(Duration::from_mins(10));

    assert!(!old_path.exists());
    assert!(new_path.exists());
    assert!(cache.root().join(&hex).exists());
}

#[cfg(unix)]
#[test]
fn cache_works_in_a_horizon_home_behind_a_symbolic_link() {
    let tmp = TempDir::new().expect("tempdir");
    let disk = tmp.path().join("disk");
    fs::create_dir(&disk).expect("mkdir");
    let home = tmp.path().join("horizon");
    std::os::unix::fs::symlink(&disk, &home).expect("symlink");
    let mut cache = StoryFilmCache::under_horizon_root(&home);
    let hex = hash_hex(b"film");
    cache.put_bytes(&hex, b"film").expect("put");
    assert!(disk.join("story-films").join(&hex).exists());
}
