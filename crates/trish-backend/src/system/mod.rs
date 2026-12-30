//! System integration ports.
//!
//! The backend core works only with these types and traits. A specific OS is
//! connected through [`SystemPorts`]; for another environment, it is enough to
//! replace the port implementations without changing search, results, or UI.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use trish_api::ClipboardKind;

/// System adapter error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemError {
    message: String,
}

impl SystemError {
    /// Creates an error with a clear description.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for SystemError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SystemError {}

/// Application record received from the system catalog.
///
/// The fields are not tied to a specific OS format: one adapter may return an
/// executable path, another a bundle identifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppRecord {
    /// Application identifier stable within the system.
    pub id: String,
    /// Display name of the application.
    pub name: String,
    /// Short subtitle for the interface (command name, bundle id, etc.).
    pub subtitle: Option<String>,
    /// Launch command interpreted only by `AppLauncher`.
    pub command: Vec<String>,
    /// Icon reference for `IconResolver`.
    pub icon: Option<String>,
    /// Fallback icon reference if the primary one is not found.
    pub icon_fallback: Option<String>,
}

/// Clipboard history record received from the system source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardRecord {
    /// Record identifier in the external storage.
    pub id: String,
    /// Record kind.
    pub kind: ClipboardKind,
    /// Single-line content preview.
    pub preview: String,
    /// Adapter-verified path to an existing preview image.
    pub image: Option<PathBuf>,
}

/// Clipboard entry content in an OS-neutral form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardContent {
    /// Plain text.
    Text(String),
    /// List of file or image paths.
    Files(Vec<PathBuf>),
}

/// Application list source.
pub trait AppCatalog: Send + Sync {
    /// Returns the discovered applications.
    fn list_apps(&self) -> Result<Vec<AppRecord>, SystemError>;
}

/// Application icon file lookup.
pub trait IconResolver: Send + Sync {
    /// Returns the path to an existing icon file, if found.
    fn resolve(&self, app: &AppRecord) -> Option<PathBuf>;
}

/// Application launcher.
pub trait AppLauncher: Send + Sync {
    /// Launches the application in the background.
    fn launch(&self, app: &AppRecord) -> Result<(), SystemError>;
}

/// Clipboard history.
pub trait Clipboard: Send + Sync {
    /// Returns entries of the given kind.
    fn list(&self, kind: ClipboardKind) -> Result<Vec<ClipboardRecord>, SystemError>;

    /// Returns the full content of an entry, or `None` if it no longer exists.
    fn content(
        &self,
        id: &str,
        kind: ClipboardKind,
    ) -> Result<Option<ClipboardContent>, SystemError>;

    /// Writes structured content back to the clipboard.
    fn write(&self, content: &ClipboardContent) -> Result<(), SystemError>;
}

/// Set of system implementations injected into the backend.
#[derive(Clone)]
pub struct SystemPorts {
    /// Application catalog.
    pub apps: Arc<dyn AppCatalog>,
    /// Icon lookup.
    pub icons: Arc<dyn IconResolver>,
    /// Application launcher.
    pub launcher: Arc<dyn AppLauncher>,
    /// Clipboard history.
    pub clipboard: Arc<dyn Clipboard>,
}

impl SystemPorts {
    /// Assembles the set of system ports.
    pub fn new(
        apps: Arc<dyn AppCatalog>,
        icons: Arc<dyn IconResolver>,
        launcher: Arc<dyn AppLauncher>,
        clipboard: Arc<dyn Clipboard>,
    ) -> Self {
        Self {
            apps,
            icons,
            launcher,
            clipboard,
        }
    }
}
