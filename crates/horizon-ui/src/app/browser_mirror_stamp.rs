//! Host-side stamping of mirrored browser panel picture status onto browser manifests.

use std::collections::BTreeSet;

use horizon_core::browser::manifest::{self, HostStampOutcome, ManifestMirror};
use horizon_core::sync::HomeBrowserPicture;

use super::HorizonApp;

#[derive(Default)]
pub(super) struct MirrorStampState {
    /// Panel local ids whose manifest this host stamped with a mirror status
    /// and has not cleared yet.
    stamped: BTreeSet<String>,
    in_flight: bool,
}

struct MirrorStampResult {
    local_id: String,
    is_set: bool,
    result: std::io::Result<HostStampOutcome>,
}

impl HorizonApp {
    /// Read the home's current watched browser picture statuses without
    /// blocking and queue a manifest stamp on the coordination worker.
    pub(super) fn stamp_browser_mirror_status(&mut self) {
        let Some(pictures) = self.sync.home_browser_pictures() else {
            return;
        };
        self.queue_browser_mirror_stamp(pictures);
    }

    pub(super) fn queue_browser_mirror_stamp(&mut self, pictures: Vec<HomeBrowserPicture>) {
        if self.browser_create_host.mirror_stamp.in_flight {
            return;
        }
        if pictures.is_empty() && self.browser_create_host.mirror_stamp.stamped.is_empty() {
            return;
        }

        let mut jobs: Vec<(String, Option<ManifestMirror>)> = Vec::new();
        let mut active_ids: BTreeSet<String> = BTreeSet::new();
        for picture in pictures {
            match picture.manifest_mirror() {
                Ok(mirror) => {
                    let local_id = picture.panel_id().to_string();
                    active_ids.insert(local_id.clone());
                    jobs.push((local_id, Some(mirror)));
                }
                Err(error) => {
                    tracing::warn!(
                        panel_id = %picture.panel_id(),
                        %error,
                        "could not build browser mirror status for manifest"
                    );
                }
            }
        }
        for stamped_id in &self.browser_create_host.mirror_stamp.stamped {
            if !active_ids.contains(stamped_id) {
                jobs.push((stamped_id.clone(), None));
            }
        }
        if jobs.is_empty() {
            return;
        }

        // Every tick with a non-empty list sends the set jobs again: an equal
        // stamp is one file read on the worker and writes nothing, and it puts
        // the status back when a panel's browser restarts and writes a new manifest.
        let root = self.host_manifest_root().to_path_buf();
        self.browser_create_host.mirror_stamp.in_flight = true;
        self.browser_create_host.io.then_if_wake(
            move || {
                let host = manifest::host_instance();
                jobs.into_iter()
                    .map(|(local_id, mirror)| {
                        let is_set = mirror.is_some();
                        let result = manifest::sync_host_mirror_in(&root, &local_id, host, mirror.as_ref());
                        MirrorStampResult {
                            local_id,
                            is_set,
                            result,
                        }
                    })
                    .collect::<Vec<_>>()
            },
            |_| false,
            move |app, outcome| {
                app.apply_browser_mirror_stamp(outcome);
            },
        );
    }

    fn apply_browser_mirror_stamp(&mut self, outcome: Option<Vec<MirrorStampResult>>) {
        let state = &mut self.browser_create_host.mirror_stamp;
        if let Some(results) = outcome {
            for entry in results {
                if entry.is_set {
                    match entry.result {
                        Ok(HostStampOutcome::Written | HostStampOutcome::Unchanged) => {
                            state.stamped.insert(entry.local_id);
                        }
                        Ok(HostStampOutcome::NotOwned) => {
                            state.stamped.remove(&entry.local_id);
                            tracing::debug!(
                                panel_id = %entry.local_id,
                                "browser manifest belongs to another Horizon host; skipping mirror stamp"
                            );
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                            state.stamped.remove(&entry.local_id);
                        }
                        Err(error) => {
                            tracing::warn!(
                                panel_id = %entry.local_id,
                                %error,
                                "could not stamp browser mirror status"
                            );
                        }
                    }
                } else {
                    match entry.result {
                        Ok(HostStampOutcome::Written | HostStampOutcome::Unchanged) => {
                            state.stamped.remove(&entry.local_id);
                        }
                        Ok(HostStampOutcome::NotOwned) => {
                            state.stamped.remove(&entry.local_id);
                            tracing::debug!(
                                panel_id = %entry.local_id,
                                "browser manifest belongs to another Horizon host; skipping mirror clear"
                            );
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                            state.stamped.remove(&entry.local_id);
                        }
                        Err(error) => {
                            tracing::warn!(
                                panel_id = %entry.local_id,
                                %error,
                                "could not clear browser mirror status"
                            );
                        }
                    }
                }
            }
        }
        state.in_flight = false;
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use horizon_core::browser::manifest::{self, BrowserManifest, ManifestMirror};
    use horizon_core::sync::{HomeBrowserPicture, HomeJpegReason};

    use crate::app::test_support::test_app;

    fn write_manifest(root: &Path, panel_local_id: &str, host: Option<&str>) -> PathBuf {
        let path = manifest::manifest_path_for_root(root, panel_local_id);
        manifest::write_at(
            &path,
            &BrowserManifest {
                panel_local_id: panel_local_id.to_string(),
                host: host.map(str::to_string),
                updated_at: 100,
                ..BrowserManifest::default()
            },
        )
        .expect("write test manifest");
        path
    }

    #[test]
    fn watched_panel_stamps_mirror_and_unchanged_tick_writes_nothing() {
        let (_temp, mut app) = test_app();
        let path = write_manifest(app.host_manifest_root(), "br-1", Some(manifest::host_instance()));

        app.queue_browser_mirror_stamp(vec![HomeBrowserPicture::h264("br-1", "Docs", 2)]);
        app.settle_browser_host_io();

        let expected = ManifestMirror {
            watchers: 2,
            picture_format: "H.264".to_string(),
            reason: None,
        };
        let stamped = manifest::read_at(&path).expect("stamped manifest");
        assert_eq!(stamped.mirror.as_ref(), Some(&expected));
        assert!(app.browser_create_host.mirror_stamp.stamped.contains("br-1"));

        // Pin updated_at to a sentinel so an accidental rewrite in the same
        // millisecond is caught without sleeping.
        let mut pinned = stamped;
        pinned.updated_at = 100;
        manifest::write_at(&path, &pinned).expect("pin updated_at");

        app.queue_browser_mirror_stamp(vec![HomeBrowserPicture::h264("br-1", "Docs", 2)]);
        app.settle_browser_host_io();

        let after = manifest::read_at(&path).expect("manifest after unchanged tick");
        assert_eq!(after.updated_at, 100, "unchanged mirror status must not rewrite");
        assert_eq!(after.mirror.as_ref(), Some(&expected));
    }

    #[test]
    fn status_change_from_h264_to_jpeg_updates_manifest() {
        let (_temp, mut app) = test_app();
        let path = write_manifest(app.host_manifest_root(), "br-1", Some(manifest::host_instance()));

        app.queue_browser_mirror_stamp(vec![HomeBrowserPicture::h264("br-1", "Docs", 1)]);
        app.settle_browser_host_io();

        app.queue_browser_mirror_stamp(vec![HomeBrowserPicture::jpeg(
            "br-1",
            "Docs",
            2,
            HomeJpegReason::NotAllWatchersAsked,
        )]);
        app.settle_browser_host_io();

        let updated = manifest::read_at(&path).expect("updated manifest");
        assert_eq!(
            updated.mirror,
            Some(ManifestMirror {
                watchers: 2,
                picture_format: "JPEG".to_string(),
                reason: Some(HomeJpegReason::NotAllWatchersAsked.description().to_string()),
            })
        );
    }

    #[test]
    fn unwatched_panel_clears_mirror_and_subsequent_empty_tick_queues_no_job() {
        let (_temp, mut app) = test_app();
        let path = write_manifest(app.host_manifest_root(), "br-1", Some(manifest::host_instance()));

        app.queue_browser_mirror_stamp(vec![HomeBrowserPicture::h264("br-1", "Docs", 1)]);
        app.settle_browser_host_io();
        assert!(manifest::read_at(&path).expect("stamped").mirror.is_some());

        app.queue_browser_mirror_stamp(Vec::new());
        app.settle_browser_host_io();
        assert_eq!(manifest::read_at(&path).expect("cleared").mirror, None);
        assert!(app.browser_create_host.mirror_stamp.stamped.is_empty());
        assert!(!app.browser_create_host.mirror_stamp.in_flight);

        app.queue_browser_mirror_stamp(Vec::new());
        assert!(
            !app.browser_create_host.mirror_stamp.in_flight,
            "empty list with empty stamped set must not queue a job"
        );
        assert!(
            !app.browser_create_host.io.busy(),
            "empty list with empty stamped set must not touch the coordination worker"
        );
    }

    #[test]
    fn manifest_of_another_host_is_untouched_and_not_tracked() {
        let (_temp, mut app) = test_app();
        let path = write_manifest(app.host_manifest_root(), "br-other", Some("another-horizon-host"));
        let before = manifest::read_at(&path).expect("initial manifest");

        app.queue_browser_mirror_stamp(vec![HomeBrowserPicture::h264("br-other", "Docs", 1)]);
        app.settle_browser_host_io();

        assert_eq!(manifest::read_at(&path).expect("untouched manifest"), before);
        assert!(
            !app.browser_create_host.mirror_stamp.stamped.contains("br-other"),
            "manifest owned by another host must not enter the stamped set"
        );
    }

    #[test]
    fn missing_manifest_leaves_stamped_set_empty() {
        let (_temp, mut app) = test_app();

        app.queue_browser_mirror_stamp(vec![HomeBrowserPicture::h264("br-missing", "Docs", 1)]);
        app.settle_browser_host_io();

        assert!(
            !app.browser_create_host.mirror_stamp.stamped.contains("br-missing"),
            "missing manifest must not enter the stamped set"
        );
        assert!(!app.browser_create_host.mirror_stamp.in_flight);
    }

    #[test]
    fn in_flight_stamp_ignores_second_call() {
        let (_temp, mut app) = test_app();
        let path = write_manifest(app.host_manifest_root(), "br-1", Some(manifest::host_instance()));
        let (release, released) = std::sync::mpsc::channel::<()>();
        app.browser_create_host.io.write(move || {
            let _ = released.recv();
        });

        app.queue_browser_mirror_stamp(vec![HomeBrowserPicture::h264("br-1", "Docs", 1)]);
        assert!(app.browser_create_host.mirror_stamp.in_flight);

        app.queue_browser_mirror_stamp(vec![HomeBrowserPicture::jpeg(
            "br-1",
            "Docs",
            2,
            HomeJpegReason::CodecSetting,
        )]);
        release.send(()).expect("release worker");
        app.settle_browser_host_io();

        assert!(!app.browser_create_host.mirror_stamp.in_flight);
        assert_eq!(
            manifest::read_at(&path).expect("manifest").mirror,
            Some(ManifestMirror {
                watchers: 1,
                picture_format: "H.264".to_string(),
                reason: None,
            }),
            "a second call while a stamp is in flight must queue nothing"
        );
    }
}
