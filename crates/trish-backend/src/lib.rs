//! Trish backend: searching, results, and activation.
//!
//! The backend does not depend on GPUI, Wayland, or a specific OS. All system
//! integration is connected through the ports in [`system`].

mod backend;
mod search;
pub mod system;

pub use backend::DefaultBackend;
pub use system::SystemPorts;
