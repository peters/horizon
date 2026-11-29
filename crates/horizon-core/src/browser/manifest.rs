//! Compatibility imports for the shared filesystem browser coordinator plus
//! Horizon's native VNC Device panel and casting coordination queues.

pub mod cast;
pub mod device;
mod queue;
pub use browserctl_control::manifest::*;
