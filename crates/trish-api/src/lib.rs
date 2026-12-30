//! Public contract between the Trish interface and backend.
//!
//! The types do not depend on GPUI, Wayland, or specific system CLIs. They can
//! be used both in-process and over a future IPC transport.

use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Opaque identifier of a search result.
///
/// The interface passes it back to [`Backend::activate`] without inspecting
/// the internal structure of the identifier.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ItemId(String);

impl ItemId {
    /// Creates an identifier from its string representation.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Returns the string representation of the identifier.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ItemId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Search scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchScope {
    /// Applications from the system catalog.
    #[default]
    Applications,
    /// The full clipboard history: text, files, and images.
    ClipboardHistory,
}

/// Clipboard history entry kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipboardKind {
    /// Text entries.
    Text,
    /// Files and directories.
    Files,
    /// Images from the clipboard.
    Images,
}

/// Search and filtering request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchRequest {
    /// Scope in which the search is performed.
    pub scope: SearchScope,
    /// Query string. An empty string returns all entries in the scope.
    pub query: String,
}

/// Search result status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchStatus {
    /// The list contains results.
    Ready,
    /// There are no results for one of the known reasons.
    Empty(EmptyReason),
}

/// Reason for an empty result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmptyReason {
    /// The source has data, but the query matched nothing.
    NoMatches,
    /// The clipboard history is empty.
    ClipboardEmpty,
}

/// Application result payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplicationItem {
    /// Display name of the application.
    pub title: String,
    /// Short subtitle from the system catalog: executable name, bundle
    /// identifier, and the like.
    pub subtitle: Option<String>,
    /// Verified icon file path, if an icon was found.
    pub icon: Option<PathBuf>,
}

/// Clipboard history result payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardItem {
    /// Entry kind.
    pub kind: ClipboardKind,
    /// Single-line preview of the entry.
    pub preview: String,
    /// Verified path to an existing preview image.
    pub image: Option<PathBuf>,
}

/// Semantic result data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ItemData {
    /// Application.
    Application(ApplicationItem),
    /// Clipboard history entry.
    Clipboard(ClipboardItem),
}

/// A single item returned by the backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResultItem {
    /// Identifier used to activate the result.
    pub id: ItemId,
    /// Semantic data for display.
    pub data: ItemData,
}

/// Response to a [`SearchRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchResponse {
    /// Scope for which the response was built.
    pub scope: SearchScope,
    /// Query for which the response was built.
    pub query: String,
    /// Ordered list of results.
    pub items: Vec<ResultItem>,
    /// Result status.
    pub status: SearchStatus,
}

/// Result of activating an item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Activation {
    /// Activated item.
    pub item: ItemId,
    /// What exactly happened.
    pub outcome: ActivationOutcome,
}

/// Activation action that was performed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivationOutcome {
    /// The application was launched.
    ApplicationLaunched,
    /// The entry was copied back to the clipboard.
    CopiedToClipboard,
}

/// System data source that failed to respond.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataSource {
    /// Application catalog.
    Applications,
    /// Clipboard history.
    Clipboard,
}

/// Typed backend error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BackendError {
    /// The system source is unavailable or returned an error.
    SourceUnavailable {
        /// Which source failed to respond.
        source: DataSource,
        /// Details from the system adapter.
        message: String,
    },
    /// The requested item no longer exists.
    NotFound {
        /// Identifier of the missing item.
        item: ItemId,
    },
    /// Failed to perform an action on the item.
    ActivationFailed {
        /// The item that was activated.
        item: ItemId,
        /// Human-readable error description.
        message: String,
    },
    /// Internal backend error.
    Internal {
        /// Internal error details.
        message: String,
    },
}

impl fmt::Display for BackendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SourceUnavailable {
                source: DataSource::Applications,
                message,
            } => write!(f, "failed to load applications: {message}"),
            Self::SourceUnavailable {
                source: DataSource::Clipboard,
                message,
            } => write!(f, "failed to load clipboard history: {message}"),
            Self::NotFound { item } => write!(f, "result \"{item}\" is no longer available"),
            Self::ActivationFailed { message, .. } => f.write_str(message),
            Self::Internal { message } => write!(f, "internal error: {message}"),
        }
    }
}

impl std::error::Error for BackendError {}

/// Backend interface used by the frontend.
pub trait Backend: Send + Sync {
    /// Forcefully reloads the given scope from the system source.
    fn refresh(&self, scope: SearchScope) -> Result<(), BackendError>;

    /// Searches the already loaded data, loading it on first access.
    fn search(&self, request: &SearchRequest) -> Result<SearchResponse, BackendError>;

    /// Performs the primary action for an item: launch an application or copy.
    fn activate(&self, id: &ItemId) -> Result<Activation, BackendError>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn search_response_has_stable_json_shape() {
        let response = SearchResponse {
            scope: SearchScope::ClipboardHistory,
            query: "cargo".to_string(),
            items: vec![
                ResultItem {
                    id: ItemId::new("app:demo"),
                    data: ItemData::Application(ApplicationItem {
                        title: "Demo".to_string(),
                        subtitle: Some("Demo".to_string()),
                        icon: Some(PathBuf::from("/icons/demo.png")),
                    }),
                },
                ResultItem {
                    id: ItemId::new("clipboard:7"),
                    data: ItemData::Clipboard(ClipboardItem {
                        kind: ClipboardKind::Files,
                        preview: "/tmp/example.txt".to_string(),
                        image: None,
                    }),
                },
            ],
            status: SearchStatus::Ready,
        };

        let value = serde_json::to_value(&response).unwrap();
        assert_eq!(
            value,
            json!({
                "scope": "clipboard_history",
                "query": "cargo",
                "items": [
                    {
                        "id": "app:demo",
                        "data": {
                            "type": "application",
                            "title": "Demo",
                            "subtitle": "Demo",
                            "icon": "/icons/demo.png"
                        }
                    },
                    {
                        "id": "clipboard:7",
                        "data": {
                            "type": "clipboard",
                            "kind": "files",
                            "preview": "/tmp/example.txt",
                            "image": null
                        }
                    }
                ],
                "status": "ready"
            })
        );

        let decoded: SearchResponse = serde_json::from_value(value).unwrap();
        assert_eq!(decoded, response);
    }

    #[test]
    fn empty_status_and_activation_roundtrip_through_json() {
        let response = SearchResponse {
            scope: SearchScope::ClipboardHistory,
            query: String::new(),
            items: Vec::new(),
            status: SearchStatus::Empty(EmptyReason::ClipboardEmpty),
        };
        let value = serde_json::to_value(&response).unwrap();
        assert_eq!(value["status"], json!({"empty": "clipboard_empty"}));
        assert_eq!(
            serde_json::from_value::<SearchResponse>(value).unwrap(),
            response
        );

        let activation = Activation {
            item: ItemId::new("clipboard:9"),
            outcome: ActivationOutcome::CopiedToClipboard,
        };
        let value = serde_json::to_value(&activation).unwrap();
        assert_eq!(
            value,
            json!({
                "item": "clipboard:9",
                "outcome": "copied_to_clipboard"
            })
        );
        assert_eq!(
            serde_json::from_value::<Activation>(value).unwrap(),
            activation
        );
    }

    #[test]
    fn requests_and_enums_use_documented_json_names() {
        let request = SearchRequest {
            scope: SearchScope::Applications,
            query: "firefox".to_string(),
        };
        let value = serde_json::to_value(&request).unwrap();
        assert_eq!(
            value,
            json!({
                "scope": "applications",
                "query": "firefox"
            })
        );
        assert_eq!(
            serde_json::from_value::<SearchRequest>(value).unwrap(),
            request
        );

        assert_eq!(
            serde_json::to_value([SearchScope::Applications, SearchScope::ClipboardHistory,])
                .unwrap(),
            json!(["applications", "clipboard_history"])
        );
        assert_eq!(
            serde_json::to_value([
                ClipboardKind::Text,
                ClipboardKind::Files,
                ClipboardKind::Images,
            ])
            .unwrap(),
            json!(["text", "files", "images"])
        );
        assert_eq!(
            serde_json::to_value([EmptyReason::NoMatches, EmptyReason::ClipboardEmpty]).unwrap(),
            json!(["no_matches", "clipboard_empty"])
        );
        assert_eq!(
            serde_json::to_value([DataSource::Applications, DataSource::Clipboard]).unwrap(),
            json!(["applications", "clipboard"])
        );
    }

    #[test]
    fn backend_errors_serialize_as_typed_objects() {
        let errors = [
            (
                BackendError::SourceUnavailable {
                    source: DataSource::Applications,
                    message: "access denied".to_string(),
                },
                json!({
                    "kind": "source_unavailable",
                    "source": "applications",
                    "message": "access denied"
                }),
            ),
            (
                BackendError::NotFound {
                    item: ItemId::new("clipboard:missing"),
                },
                json!({
                    "kind": "not_found",
                    "item": "clipboard:missing"
                }),
            ),
            (
                BackendError::ActivationFailed {
                    item: ItemId::new("app:demo"),
                    message: "failed to start".to_string(),
                },
                json!({
                    "kind": "activation_failed",
                    "item": "app:demo",
                    "message": "failed to start"
                }),
            ),
            (
                BackendError::Internal {
                    message: "failure".to_string(),
                },
                json!({
                    "kind": "internal",
                    "message": "failure"
                }),
            ),
        ];

        for (error, expected) in errors {
            let value = serde_json::to_value(&error).unwrap();
            assert_eq!(value, expected);
            assert_eq!(
                serde_json::from_value::<BackendError>(value).unwrap(),
                error
            );
        }
    }
}
