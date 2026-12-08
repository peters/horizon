//! Home encode decision logic and picture format status accessors for mirrored device panels.

use horizon_sync_protocol::{DeviceFrameFormat, DeviceWatchDemand};

use super::{DeviceFrameExporter, MAX_H264_FAILURES_BEFORE_JPEG};
use crate::sync::browser::{
    BrowserPictureFormat, HomeDevicePicture, HomeJpegReason, LibraryJpegReason, library_state_jpeg_reason,
};

/// Home-side encode decision shared by frame export, FPS demand calculation, and status reporting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DeviceEncodeDecision {
    H264,
    Jpeg(HomeJpegReason),
}

impl DeviceEncodeDecision {
    pub(super) const fn resolve(
        allow_codec: bool,
        h264_failures: u8,
        max_failures: u8,
        library_reason: Option<LibraryJpegReason>,
        wants_h264: bool,
    ) -> Self {
        if !allow_codec {
            return Self::Jpeg(HomeJpegReason::CodecSetting);
        }
        if h264_failures >= max_failures {
            return Self::Jpeg(HomeJpegReason::EncoderFailed);
        }
        if let Some(reason) = library_reason {
            return Self::Jpeg(reason.into_home());
        }
        if !wants_h264 {
            return Self::Jpeg(HomeJpegReason::NotAllWatchersAsked);
        }
        Self::H264
    }

    pub(super) const fn is_h264(self) -> bool {
        matches!(self, Self::H264)
    }

    pub(super) fn matches(self, format: BrowserPictureFormat, reason: Option<HomeJpegReason>) -> bool {
        match self {
            Self::H264 => format == BrowserPictureFormat::H264 && reason.is_none(),
            Self::Jpeg(expected) => format == BrowserPictureFormat::Jpeg && reason == Some(expected),
        }
    }

    pub(super) fn into_picture(self, panel_id: &str, title: &str, watchers: u32) -> HomeDevicePicture {
        match self {
            Self::H264 => HomeDevicePicture::h264(panel_id, title, watchers),
            Self::Jpeg(reason) => HomeDevicePicture::jpeg(panel_id, title, watchers, reason),
        }
    }
}

impl DeviceFrameExporter {
    pub(super) fn library_reason(&self) -> Option<LibraryJpegReason> {
        if self.factory_override.is_some() {
            return None;
        }
        self.library.with_state(library_state_jpeg_reason)
    }

    pub(super) fn panel_encode_decision(
        &self,
        demand: &DeviceWatchDemand,
        h264_failures: u8,
        library_reason: Option<LibraryJpegReason>,
    ) -> DeviceEncodeDecision {
        DeviceEncodeDecision::resolve(
            self.config.video_codec.allows_h264(),
            h264_failures,
            MAX_H264_FAILURES_BEFORE_JPEG,
            library_reason,
            demand.format == DeviceFrameFormat::H264 as i32,
        )
    }

    pub(crate) fn picture_statuses<'a>(&self, title_for: impl Fn(&str) -> &'a str) -> Vec<HomeDevicePicture> {
        let library_reason = self.library_reason();
        let mut out: Vec<HomeDevicePicture> = self
            .panels
            .iter()
            .filter_map(|(panel_id, state)| {
                let demand = state.demand.as_ref().filter(|d| d.active_watchers > 0)?;
                let title = title_for(panel_id);
                Some(
                    self.panel_encode_decision(demand, state.h264_failures, library_reason)
                        .into_picture(panel_id, title, demand.active_watchers),
                )
            })
            .collect();
        out.sort_by(|a, b| a.panel_id().cmp(b.panel_id()));
        out
    }

    pub(crate) fn has_picture_status_change<'a>(
        &self,
        current: &[HomeDevicePicture],
        title_for: impl Fn(&str) -> &'a str,
    ) -> bool {
        let active_count = self
            .panels
            .values()
            .filter(|state| state.demand.as_ref().is_some_and(|d| d.active_watchers > 0))
            .count();
        if active_count != current.len() {
            return true;
        }
        if current.is_empty() {
            return false;
        }
        let library_reason = self.library_reason();
        for entry in current {
            let Some(state) = self.panels.get(entry.panel_id()) else {
                return true;
            };
            let Some(demand) = state.demand.as_ref().filter(|d| d.active_watchers > 0) else {
                return true;
            };
            if demand.active_watchers != entry.watchers() || title_for(entry.panel_id()) != entry.title() {
                return true;
            }
            if !self
                .panel_encode_decision(demand, state.h264_failures, library_reason)
                .matches(entry.format(), entry.jpeg_reason())
            {
                return true;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_device_picture_constructors_enforce_format_reason_invariant() {
        let h264 = HomeDevicePicture::h264("dev-1", "Lab PC", 1);
        assert_eq!(h264.panel_id(), "dev-1");
        assert_eq!(h264.title(), "Lab PC");
        assert_eq!(h264.watchers(), 1);
        assert_eq!(h264.format(), BrowserPictureFormat::H264);
        assert_eq!(h264.jpeg_reason(), None);

        let jpeg = HomeDevicePicture::jpeg("dev-2", "Build Box", 2, HomeJpegReason::NotAllWatchersAsked);
        assert_eq!(jpeg.panel_id(), "dev-2");
        assert_eq!(jpeg.title(), "Build Box");
        assert_eq!(jpeg.watchers(), 2);
        assert_eq!(jpeg.format(), BrowserPictureFormat::Jpeg);
        assert_eq!(jpeg.jpeg_reason(), Some(HomeJpegReason::NotAllWatchersAsked));
    }

    #[test]
    fn device_encode_decision_covers_every_reason_and_priority_order() {
        // Codec setting beats encoder failure, library state, and watcher format.
        assert_eq!(
            DeviceEncodeDecision::resolve(false, 3, 3, Some(LibraryJpegReason::Failed), false),
            DeviceEncodeDecision::Jpeg(HomeJpegReason::CodecSetting)
        );
        // Encoder failure beats library failure and watcher format.
        assert_eq!(
            DeviceEncodeDecision::resolve(true, 3, 3, Some(LibraryJpegReason::Failed), false),
            DeviceEncodeDecision::Jpeg(HomeJpegReason::EncoderFailed)
        );
        // Library state beats watcher format.
        let lib_cases = [
            (LibraryJpegReason::CodecSetting, HomeJpegReason::CodecSetting),
            (LibraryJpegReason::Loading, HomeJpegReason::LibraryLoading),
            (LibraryJpegReason::Failed, HomeJpegReason::LibraryFailed),
            (LibraryJpegReason::Unsupported, HomeJpegReason::LibraryUnsupported),
        ];
        for (lib_reason, expected) in lib_cases {
            assert_eq!(
                DeviceEncodeDecision::resolve(true, 0, 3, Some(lib_reason), false),
                DeviceEncodeDecision::Jpeg(expected)
            );
        }
        // Demand not asking for H.264 reports NotAllWatchersAsked.
        assert_eq!(
            DeviceEncodeDecision::resolve(true, 0, 3, None, false),
            DeviceEncodeDecision::Jpeg(HomeJpegReason::NotAllWatchersAsked)
        );
        // Ready encoder + H.264 demand reports H264.
        assert_eq!(
            DeviceEncodeDecision::resolve(true, 2, 3, None, true),
            DeviceEncodeDecision::H264
        );
    }
}
