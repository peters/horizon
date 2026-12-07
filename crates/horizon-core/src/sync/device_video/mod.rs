//! Pinned runtime loader of the vendor prebuilt H.264 encoder library for mirrored device panels.

pub(crate) mod library;

pub use self::library::{
    DeviceVideoLibraryManager, DeviceVideoLibraryState, OPENH264_LIBRARY_VERSION, OPENH264_VENDOR_HOST,
    OpenH264LibraryError, PINNED_LIBRARIES, PinnedOpenH264Library, ensure_current_target_library,
};
