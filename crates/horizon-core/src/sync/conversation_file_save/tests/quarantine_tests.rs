use std::time::{Duration, UNIX_EPOCH};

use super::super::quarantine::quarantine_value;

#[test]
fn conversation_file_save_quarantine_value_has_browser_flags_hex_seconds_and_application() {
    let downloaded_at = UNIX_EPOCH + Duration::from_secs(0x6b1c_3b2b);

    assert_eq!(quarantine_value(downloaded_at), "0081;6b1c3b2b;Horizon;");
    assert_eq!(quarantine_value(UNIX_EPOCH), "0081;00000000;Horizon;");
    assert_eq!(
        quarantine_value(UNIX_EPOCH - Duration::from_secs(1)),
        "0081;00000000;Horizon;"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn conversation_file_save_write_marks_the_saved_file_as_downloaded_on_macos() {
    use std::time::SystemTime;

    use tempfile::tempdir;

    use super::super::quarantine::QUARANTINE_ATTRIBUTE;
    use super::super::write::PartFileWriter;

    let tmp = tempdir().expect("tempdir");
    let target = tmp.path().join("Downloads").join("Horizon");
    let now = SystemTime::now();

    let mut writer = PartFileWriter::start(target, now).expect("start");
    writer.write_chunk(b"#!/bin/sh\n").expect("chunk");
    let saved = writer.finish_and_commit(10, "run.sh").expect("commit");

    let mut value = [0u8; 64];
    let len = rustix::fs::getxattr(&saved, QUARANTINE_ATTRIBUTE, &mut value[..]).expect("download mark");
    assert_eq!(&value[..len], quarantine_value(now).as_bytes());
}
