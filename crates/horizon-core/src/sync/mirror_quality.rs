//! Picture quality that an away device requests for one mirrored browser panel.
//!
//! A home honours three fields of a browser watch target: the JPEG quality, the
//! frame rate and the largest picture size. A preset sets the first two, so each
//! choice in the user interface is one that the home really applies.

/// Frame rate and JPEG quality of one browser watch target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MirrorWatchRates {
    pub max_fps: u32,
    pub quality: u32,
}

/// Picture quality preset of one mirrored browser panel on this device.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MirrorPictureQuality {
    DataSaver,
    #[default]
    Balanced,
    Sharp,
}

impl MirrorPictureQuality {
    pub const ALL: [Self; 3] = [Self::DataSaver, Self::Balanced, Self::Sharp];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::DataSaver => "Data saver",
            Self::Balanced => "Balanced",
            Self::Sharp => "Sharp",
        }
    }

    /// One line that says what the preset costs and gives.
    #[must_use]
    pub const fn hint(self) -> &'static str {
        match self {
            Self::DataSaver => "Least data: a softer picture and slower motion",
            Self::Balanced => "A clear picture with moderate data use",
            Self::Sharp => "Most detail: the sharpest picture, uses the most data",
        }
    }

    /// The rates to request. A panel without keyboard focus asks for less.
    #[must_use]
    pub const fn watch_rates(self, focused: bool) -> MirrorWatchRates {
        let (max_fps, quality) = match (self, focused) {
            (Self::DataSaver, true) => (5, 40),
            (Self::DataSaver, false) => (2, 35),
            (Self::Balanced, true) => (10, 75),
            (Self::Balanced, false) => (4, 55),
            (Self::Sharp, true) => (10, 85),
            (Self::Sharp, false) => (4, 70),
        };
        MirrorWatchRates { max_fps, quality }
    }
}

#[cfg(test)]
mod tests {
    use horizon_sync_protocol::{MAX_BROWSER_FPS, MAX_BROWSER_QUALITY, MIN_BROWSER_FPS, MIN_BROWSER_QUALITY};

    use super::{MirrorPictureQuality, MirrorWatchRates};

    #[test]
    fn balanced_is_the_default_and_keeps_the_rates_from_before_the_presets() {
        let balanced = MirrorPictureQuality::default();
        assert_eq!(balanced, MirrorPictureQuality::Balanced);
        assert_eq!(
            balanced.watch_rates(true),
            MirrorWatchRates {
                max_fps: 10,
                quality: 75
            }
        );
        assert_eq!(
            balanced.watch_rates(false),
            MirrorWatchRates {
                max_fps: 4,
                quality: 55
            }
        );
    }

    #[test]
    fn each_preset_requests_rates_that_a_home_applies_without_a_clamp() {
        for preset in MirrorPictureQuality::ALL {
            for focused in [true, false] {
                let rates = preset.watch_rates(focused);
                assert!(
                    (MIN_BROWSER_FPS..=MAX_BROWSER_FPS).contains(&rates.max_fps),
                    "{preset:?} focused={focused} frame rate {}",
                    rates.max_fps
                );
                assert!(
                    (MIN_BROWSER_QUALITY..=MAX_BROWSER_QUALITY).contains(&rates.quality),
                    "{preset:?} focused={focused} quality {}",
                    rates.quality
                );
            }
        }
    }

    #[test]
    fn a_higher_preset_never_requests_less_than_a_lower_preset() {
        for focused in [true, false] {
            let [saver, balanced, sharp] = MirrorPictureQuality::ALL.map(|preset| preset.watch_rates(focused));
            assert!(saver.quality < balanced.quality && balanced.quality < sharp.quality);
            assert!(saver.max_fps <= balanced.max_fps && balanced.max_fps <= sharp.max_fps);
        }
    }

    #[test]
    fn each_preset_has_its_own_label_and_hint() {
        let labels: std::collections::HashSet<_> = MirrorPictureQuality::ALL.iter().map(|p| p.label()).collect();
        let hints: std::collections::HashSet<_> = MirrorPictureQuality::ALL.iter().map(|p| p.hint()).collect();
        assert_eq!(labels.len(), 3);
        assert_eq!(hints.len(), 3);
    }
}
