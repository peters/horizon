//! Compatibility imports for the shared filesystem browser coordinator plus
//! Horizon's native VNC Device panel and casting coordination queues.

pub mod cast;
pub mod credentials;
pub mod device;
pub mod live_host;
pub mod machine;
mod mcp_input;
pub mod notify;
pub mod profile;
mod queue;
pub mod route;
pub mod sync_sim;
pub mod testing;
pub use browserctl_control::manifest::*;
