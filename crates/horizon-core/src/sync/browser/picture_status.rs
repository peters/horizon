//! Picture format status types and shared reason mapping for mirrored browser panels.

use crate::browser::manifest::ManifestMirror;
use crate::sync::device_video::DeviceVideoLibraryState;

/// Picture format currently used for a mirrored browser panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrowserPictureFormat {
    Jpeg,
    H264,
}

impl BrowserPictureFormat {
    /// Short user-facing format label shared by CLI and UI.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Jpeg => "JPEG",
            Self::H264 => "H.264",
        }
    }
}

/// Why an away device shows a mirrored browser panel as JPEG instead of H.264.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AwayJpegReason {
    CodecSetting,
    LibraryLoading,
    LibraryFailed,
    LibraryUnsupported,
    HomeHasNoH264,
    HomeSendsJpeg,
}

impl AwayJpegReason {
    /// Short plain-English explanation shared by CLI and UI.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::CodecSetting => "This device is set to JPEG",
            Self::LibraryLoading => "Horizon is getting the H.264 library",
            Self::LibraryFailed => "The H.264 library did not load on this device",
            Self::LibraryUnsupported => "There is no H.264 library for this type of device",
            Self::HomeHasNoH264 => "The home does not offer H.264",
            Self::HomeSendsJpeg => "The home sends JPEG now",
        }
    }
}

/// Why a home sends a watched browser panel as JPEG instead of H.264.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HomeJpegReason {
    NotAllWatchersAsked,
    CodecSetting,
    LibraryLoading,
    LibraryFailed,
    LibraryUnsupported,
    EncoderFailed,
}

impl HomeJpegReason {
    /// Short plain-English explanation shared by CLI and UI.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::NotAllWatchersAsked => "Not every watching device asked for H.264",
            Self::CodecSetting => "This home is set to JPEG",
            Self::LibraryLoading => "Horizon is getting the H.264 library",
            Self::LibraryFailed => "The H.264 library did not load on this home",
            Self::LibraryUnsupported => "There is no H.264 library for this type of machine",
            Self::EncoderFailed => "The H.264 encoder failed for this panel",
        }
    }
}

/// Picture format status observed on an away device for one mirrored browser panel.
///
/// Invariant enforced by construction: `H264` has no `jpeg_reason`, and `Jpeg` always has one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AwayBrowserPicture {
    format: BrowserPictureFormat,
    jpeg_reason: Option<AwayJpegReason>,
}

impl AwayBrowserPicture {
    #[must_use]
    pub const fn h264() -> Self {
        Self {
            format: BrowserPictureFormat::H264,
            jpeg_reason: None,
        }
    }

    #[must_use]
    pub const fn jpeg(reason: AwayJpegReason) -> Self {
        Self {
            format: BrowserPictureFormat::Jpeg,
            jpeg_reason: Some(reason),
        }
    }

    #[must_use]
    pub const fn format(self) -> BrowserPictureFormat {
        self.format
    }

    #[must_use]
    pub const fn jpeg_reason(self) -> Option<AwayJpegReason> {
        self.jpeg_reason
    }
}

/// Picture format status observed on a home for one currently watched browser or device panel.
///
/// Invariant enforced by construction: `H264` has no `jpeg_reason`, and `Jpeg` always has one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HomePanelPicture {
    panel_id: String,
    title: String,
    watchers: u32,
    format: BrowserPictureFormat,
    jpeg_reason: Option<HomeJpegReason>,
}

/// Picture status entry used by the home's `browser_pictures` list.
pub type HomeBrowserPicture = HomePanelPicture;

/// Picture status entry used by the home's `device_pictures` list.
pub type HomeDevicePicture = HomePanelPicture;

impl HomePanelPicture {
    #[must_use]
    pub fn h264(panel_id: impl Into<String>, title: impl Into<String>, watchers: u32) -> Self {
        Self {
            panel_id: panel_id.into(),
            title: title.into(),
            watchers,
            format: BrowserPictureFormat::H264,
            jpeg_reason: None,
        }
    }

    #[must_use]
    pub fn jpeg(panel_id: impl Into<String>, title: impl Into<String>, watchers: u32, reason: HomeJpegReason) -> Self {
        Self {
            panel_id: panel_id.into(),
            title: title.into(),
            watchers,
            format: BrowserPictureFormat::Jpeg,
            jpeg_reason: Some(reason),
        }
    }

    #[must_use]
    pub fn panel_id(&self) -> &str {
        &self.panel_id
    }

    #[must_use]
    pub fn title(&self) -> &str {
        &self.title
    }

    #[must_use]
    pub const fn watchers(&self) -> u32 {
        self.watchers
    }

    #[must_use]
    pub const fn format(&self) -> BrowserPictureFormat {
        self.format
    }

    #[must_use]
    pub const fn jpeg_reason(&self) -> Option<HomeJpegReason> {
        self.jpeg_reason
    }

    /// The mirror status that the browser panel record shows for this panel.
    ///
    /// # Errors
    /// Returns `InvalidInput` if a format label or JPEG reason fails the
    /// manifest text validation limits.
    pub fn manifest_mirror(&self) -> std::io::Result<ManifestMirror> {
        ManifestMirror::new(
            self.watchers(),
            self.format().label(),
            self.jpeg_reason().map(HomeJpegReason::description),
        )
    }
}

/// Shared mapping from `DeviceVideoLibraryState` to the library-level JPEG reason used by both
/// away and home status resolvers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LibraryJpegReason {
    CodecSetting,
    Loading,
    Failed,
    Unsupported,
}

impl LibraryJpegReason {
    pub(crate) const fn into_away(self) -> AwayJpegReason {
        match self {
            Self::CodecSetting => AwayJpegReason::CodecSetting,
            Self::Loading => AwayJpegReason::LibraryLoading,
            Self::Failed => AwayJpegReason::LibraryFailed,
            Self::Unsupported => AwayJpegReason::LibraryUnsupported,
        }
    }

    pub(crate) const fn into_home(self) -> HomeJpegReason {
        match self {
            Self::CodecSetting => HomeJpegReason::CodecSetting,
            Self::Loading => HomeJpegReason::LibraryLoading,
            Self::Failed => HomeJpegReason::LibraryFailed,
            Self::Unsupported => HomeJpegReason::LibraryUnsupported,
        }
    }
}

/// Map `DeviceVideoLibraryState` to a shared JPEG reason when the library is not ready.
///
/// Returns `None` when `state` is `Ready`. Callers check the codec setting first so `Disabled`
/// only acts as a fallback if the library was created with H.264 disabled.
pub(crate) const fn library_state_jpeg_reason(state: &DeviceVideoLibraryState) -> Option<LibraryJpegReason> {
    match state {
        DeviceVideoLibraryState::Ready { .. } => None,
        DeviceVideoLibraryState::Disabled => Some(LibraryJpegReason::CodecSetting),
        DeviceVideoLibraryState::Idle | DeviceVideoLibraryState::Downloading => Some(LibraryJpegReason::Loading),
        DeviceVideoLibraryState::Failed(_) => Some(LibraryJpegReason::Failed),
        DeviceVideoLibraryState::UnsupportedTarget => Some(LibraryJpegReason::Unsupported),
    }
}

/// Inputs for [`resolve_away_picture`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AwayPictureInputs {
    pub(crate) allow_codec: bool,
    pub(crate) library_reason: Option<LibraryJpegReason>,
    pub(crate) advertised: bool,
    pub(crate) hub_supported: bool,
    pub(crate) last_decoded: Option<BrowserPictureFormat>,
}

/// Resolve the away-side picture status in strict check order:
/// setting, then library state, then advertised/hub capability, then what actually arrived.
///
/// When `allow_codec` is `true` and `library_reason` is `None` (the library is ready) while
/// `advertised` is still `false`, this maps to [`AwayJpegReason::LibraryLoading`] because the
/// connection was made before the library finished loading and `capabilities_are_stale` is
/// about to replace it with a connection that advertises `browser-video-v1`.
pub(crate) const fn resolve_away_picture(inputs: AwayPictureInputs) -> AwayBrowserPicture {
    if !inputs.allow_codec {
        return AwayBrowserPicture::jpeg(AwayJpegReason::CodecSetting);
    }
    if let Some(reason) = inputs.library_reason {
        return AwayBrowserPicture::jpeg(reason.into_away());
    }
    if !inputs.advertised {
        return AwayBrowserPicture::jpeg(AwayJpegReason::LibraryLoading);
    }
    if !inputs.hub_supported {
        return AwayBrowserPicture::jpeg(AwayJpegReason::HomeHasNoH264);
    }
    if matches!(inputs.last_decoded, Some(BrowserPictureFormat::Jpeg)) {
        return AwayBrowserPicture::jpeg(AwayJpegReason::HomeSendsJpeg);
    }
    AwayBrowserPicture::h264()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn ready_state() -> DeviceVideoLibraryState {
        DeviceVideoLibraryState::Ready {
            version: "2.7.0",
            path: PathBuf::from("test-openh264"),
        }
    }

    #[test]
    fn away_and_home_constructors_enforce_format_reason_invariant() {
        let away_h264 = AwayBrowserPicture::h264();
        assert_eq!(away_h264.format(), BrowserPictureFormat::H264);
        assert_eq!(away_h264.jpeg_reason(), None);

        let away_jpeg = AwayBrowserPicture::jpeg(AwayJpegReason::HomeSendsJpeg);
        assert_eq!(away_jpeg.format(), BrowserPictureFormat::Jpeg);
        assert_eq!(away_jpeg.jpeg_reason(), Some(AwayJpegReason::HomeSendsJpeg));

        let home_h264 = HomeBrowserPicture::h264("br-1", "Docs", 1);
        assert_eq!(home_h264.panel_id(), "br-1");
        assert_eq!(home_h264.title(), "Docs");
        assert_eq!(home_h264.watchers(), 1);
        assert_eq!(home_h264.format(), BrowserPictureFormat::H264);
        assert_eq!(home_h264.jpeg_reason(), None);

        let home_jpeg = HomeBrowserPicture::jpeg("br-2", "App", 2, HomeJpegReason::NotAllWatchersAsked);
        assert_eq!(home_jpeg.format(), BrowserPictureFormat::Jpeg);
        assert_eq!(home_jpeg.jpeg_reason(), Some(HomeJpegReason::NotAllWatchersAsked));
    }

    #[test]
    fn shared_library_state_mapping_covers_every_variant() {
        assert_eq!(library_state_jpeg_reason(&ready_state()), None);
        assert_eq!(
            library_state_jpeg_reason(&DeviceVideoLibraryState::Disabled),
            Some(LibraryJpegReason::CodecSetting)
        );
        assert_eq!(
            library_state_jpeg_reason(&DeviceVideoLibraryState::Idle),
            Some(LibraryJpegReason::Loading)
        );
        assert_eq!(
            library_state_jpeg_reason(&DeviceVideoLibraryState::Downloading),
            Some(LibraryJpegReason::Loading)
        );
        assert_eq!(
            library_state_jpeg_reason(&DeviceVideoLibraryState::Failed("boom".into())),
            Some(LibraryJpegReason::Failed)
        );
        assert_eq!(
            library_state_jpeg_reason(&DeviceVideoLibraryState::UnsupportedTarget),
            Some(LibraryJpegReason::Unsupported)
        );
    }

    #[test]
    fn away_reason_check_order_is_setting_library_home_then_received_format() {
        // Setting beats library failure, missing home support, and received JPEG.
        assert_eq!(
            resolve_away_picture(AwayPictureInputs {
                allow_codec: false,
                library_reason: Some(LibraryJpegReason::Failed),
                advertised: false,
                hub_supported: false,
                last_decoded: Some(BrowserPictureFormat::Jpeg),
            }),
            AwayBrowserPicture::jpeg(AwayJpegReason::CodecSetting)
        );
        // Library state beats missing home support and received JPEG.
        assert_eq!(
            resolve_away_picture(AwayPictureInputs {
                allow_codec: true,
                library_reason: Some(LibraryJpegReason::Unsupported),
                advertised: false,
                hub_supported: false,
                last_decoded: Some(BrowserPictureFormat::Jpeg),
            }),
            AwayBrowserPicture::jpeg(AwayJpegReason::LibraryUnsupported)
        );
        assert_eq!(
            resolve_away_picture(AwayPictureInputs {
                allow_codec: true,
                library_reason: Some(LibraryJpegReason::Failed),
                advertised: true,
                hub_supported: false,
                last_decoded: Some(BrowserPictureFormat::Jpeg),
            }),
            AwayBrowserPicture::jpeg(AwayJpegReason::LibraryFailed)
        );
        assert_eq!(
            resolve_away_picture(AwayPictureInputs {
                allow_codec: true,
                library_reason: Some(LibraryJpegReason::Loading),
                advertised: false,
                hub_supported: false,
                last_decoded: Some(BrowserPictureFormat::Jpeg),
            }),
            AwayBrowserPicture::jpeg(AwayJpegReason::LibraryLoading)
        );
        // Ready library before reconnect advertises browser-video-v1 maps to LibraryLoading.
        assert_eq!(
            resolve_away_picture(AwayPictureInputs {
                allow_codec: true,
                library_reason: None,
                advertised: false,
                hub_supported: false,
                last_decoded: Some(BrowserPictureFormat::Jpeg),
            }),
            AwayBrowserPicture::jpeg(AwayJpegReason::LibraryLoading)
        );
        // Home capability beats received JPEG.
        assert_eq!(
            resolve_away_picture(AwayPictureInputs {
                allow_codec: true,
                library_reason: None,
                advertised: true,
                hub_supported: false,
                last_decoded: Some(BrowserPictureFormat::Jpeg),
            }),
            AwayBrowserPicture::jpeg(AwayJpegReason::HomeHasNoH264)
        );
        // Received JPEG yields HomeSendsJpeg when both sides support H.264.
        assert_eq!(
            resolve_away_picture(AwayPictureInputs {
                allow_codec: true,
                library_reason: None,
                advertised: true,
                hub_supported: true,
                last_decoded: Some(BrowserPictureFormat::Jpeg),
            }),
            AwayBrowserPicture::jpeg(AwayJpegReason::HomeSendsJpeg)
        );
        // Before first picture or after H.264 picture, reports H.264.
        assert_eq!(
            resolve_away_picture(AwayPictureInputs {
                allow_codec: true,
                library_reason: None,
                advertised: true,
                hub_supported: true,
                last_decoded: None,
            }),
            AwayBrowserPicture::h264()
        );
        assert_eq!(
            resolve_away_picture(AwayPictureInputs {
                allow_codec: true,
                library_reason: None,
                advertised: true,
                hub_supported: true,
                last_decoded: Some(BrowserPictureFormat::H264),
            }),
            AwayBrowserPicture::h264()
        );
    }

    #[test]
    fn reason_descriptions_are_non_empty_and_plain_english() {
        let away_reasons = [
            AwayJpegReason::CodecSetting,
            AwayJpegReason::LibraryLoading,
            AwayJpegReason::LibraryFailed,
            AwayJpegReason::LibraryUnsupported,
            AwayJpegReason::HomeHasNoH264,
            AwayJpegReason::HomeSendsJpeg,
        ];
        for reason in away_reasons {
            let text = reason.description();
            assert!(!text.is_empty());
            assert!(!text.ends_with('.'));
        }

        let home_reasons = [
            HomeJpegReason::NotAllWatchersAsked,
            HomeJpegReason::CodecSetting,
            HomeJpegReason::LibraryLoading,
            HomeJpegReason::LibraryFailed,
            HomeJpegReason::LibraryUnsupported,
            HomeJpegReason::EncoderFailed,
        ];
        for reason in home_reasons {
            let text = reason.description();
            assert!(!text.is_empty());
            assert!(!text.ends_with('.'));
        }
    }

    #[test]
    fn manifest_mirror_accepts_every_format_and_home_reason() {
        for format in [BrowserPictureFormat::H264, BrowserPictureFormat::Jpeg] {
            let picture = match format {
                BrowserPictureFormat::H264 => HomeBrowserPicture::h264("br-1", "Docs", 1),
                BrowserPictureFormat::Jpeg => HomeBrowserPicture::jpeg("br-1", "Docs", 1, HomeJpegReason::CodecSetting),
            };
            assert!(picture.manifest_mirror().is_ok());
        }

        let home_reasons = [
            HomeJpegReason::NotAllWatchersAsked,
            HomeJpegReason::CodecSetting,
            HomeJpegReason::LibraryLoading,
            HomeJpegReason::LibraryFailed,
            HomeJpegReason::LibraryUnsupported,
            HomeJpegReason::EncoderFailed,
        ];
        for reason in home_reasons {
            let picture = HomeBrowserPicture::jpeg("br-1", "Docs", 1, reason);
            let mirror = picture
                .manifest_mirror()
                .expect("every home JPEG reason fits manifest limits");
            assert_eq!(mirror.picture_format, "JPEG");
            assert_eq!(mirror.reason.as_deref(), Some(reason.description()));
        }
    }

    #[test]
    fn manifest_mirror_matches_h264_and_jpeg_values() {
        let h264 = HomeBrowserPicture::h264("br-1", "Docs", 2)
            .manifest_mirror()
            .expect("h264 mirror");
        assert_eq!(
            h264,
            ManifestMirror {
                watchers: 2,
                picture_format: "H.264".to_string(),
                reason: None,
            }
        );

        let jpeg = HomeBrowserPicture::jpeg("br-2", "App", 3, HomeJpegReason::NotAllWatchersAsked)
            .manifest_mirror()
            .expect("jpeg mirror");
        assert_eq!(
            jpeg,
            ManifestMirror {
                watchers: 3,
                picture_format: "JPEG".to_string(),
                reason: Some(HomeJpegReason::NotAllWatchersAsked.description().to_string()),
            }
        );
    }
}
