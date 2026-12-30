//! Trish system adapter for Linux.
//!
//! Implements the `trish_backend::system` ports: the `.desktop` application
//! catalog, icon lookup, process launching, and clipboard history through
//! `stash` + `wl-copy`.

mod clipboard;
mod desktop;
mod icons;
mod launcher;
mod paths;

use std::sync::Arc;

use trish_backend::SystemPorts;

pub use clipboard::StashClipboard;
pub use desktop::{LinuxAppCatalog, default_app_dirs};
pub use icons::{LinuxIconResolver, default_icon_roots, default_pixmap_dirs};
pub use launcher::LinuxAppLauncher;

/// Assembles system ports with the Linux implementations.
pub fn system_ports() -> SystemPorts {
    SystemPorts::new(
        Arc::new(LinuxAppCatalog::default()),
        Arc::new(LinuxIconResolver::default()),
        Arc::new(LinuxAppLauncher),
        Arc::new(StashClipboard::default()),
    )
}
