use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use trish_api::{
    ActivationOutcome, Backend, BackendError, ClipboardKind, DataSource, EmptyReason, ItemData,
    ItemId, SearchRequest, SearchScope, SearchStatus,
};
use trish_backend::DefaultBackend;
use trish_backend::system::{
    AppCatalog, AppLauncher, AppRecord, Clipboard, ClipboardContent, ClipboardRecord, IconResolver,
    SystemError, SystemPorts,
};

#[derive(Default)]
struct Shared {
    apps: Vec<AppRecord>,
    app_error: Option<String>,
    launch_error: Option<String>,
    icons: HashMap<String, PathBuf>,
    clipboard_entries: Vec<ClipboardRecord>,
    clipboard_contents: HashMap<String, ClipboardContent>,
    clipboard_error: Option<String>,
    write_error: Option<String>,
    launched: Vec<String>,
    written: Vec<ClipboardContent>,
}

#[derive(Clone)]
struct FakeSystem {
    shared: Arc<Mutex<Shared>>,
}

impl FakeSystem {
    fn new() -> (Self, Arc<Mutex<Shared>>) {
        let shared = Arc::new(Mutex::new(Shared::default()));
        (
            Self {
                shared: Arc::clone(&shared),
            },
            shared,
        )
    }

    fn backend(&self) -> DefaultBackend {
        let ports = SystemPorts::new(
            Arc::new(self.clone()),
            Arc::new(self.clone()),
            Arc::new(self.clone()),
            Arc::new(self.clone()),
        );
        DefaultBackend::new(ports)
    }
}

impl AppCatalog for FakeSystem {
    fn list_apps(&self) -> Result<Vec<AppRecord>, SystemError> {
        let shared = self.shared.lock().unwrap();
        if let Some(message) = &shared.app_error {
            return Err(SystemError::new(message.clone()));
        }
        Ok(shared.apps.clone())
    }
}

impl IconResolver for FakeSystem {
    fn resolve(&self, app: &AppRecord) -> Option<PathBuf> {
        self.shared.lock().unwrap().icons.get(&app.id).cloned()
    }
}

impl AppLauncher for FakeSystem {
    fn launch(&self, app: &AppRecord) -> Result<(), SystemError> {
        let mut shared = self.shared.lock().unwrap();
        if let Some(message) = &shared.launch_error {
            return Err(SystemError::new(message.clone()));
        }
        shared.launched.push(app.id.clone());
        Ok(())
    }
}

impl Clipboard for FakeSystem {
    fn list(&self, kind: ClipboardKind) -> Result<Vec<ClipboardRecord>, SystemError> {
        let shared = self.shared.lock().unwrap();
        if let Some(message) = &shared.clipboard_error {
            return Err(SystemError::new(message.clone()));
        }
        Ok(shared
            .clipboard_entries
            .iter()
            .filter(|entry| entry.kind == kind)
            .cloned()
            .collect())
    }

    fn content(
        &self,
        id: &str,
        _kind: ClipboardKind,
    ) -> Result<Option<ClipboardContent>, SystemError> {
        let shared = self.shared.lock().unwrap();
        if let Some(message) = &shared.clipboard_error {
            return Err(SystemError::new(message.clone()));
        }
        Ok(shared.clipboard_contents.get(id).cloned())
    }

    fn write(&self, content: &ClipboardContent) -> Result<(), SystemError> {
        let mut shared = self.shared.lock().unwrap();
        if let Some(message) = &shared.write_error {
            return Err(SystemError::new(message.clone()));
        }
        shared.written.push(content.clone());
        Ok(())
    }
}

fn app(name: &str, command: &str, id: &str) -> AppRecord {
    let command: Vec<String> = command.split_whitespace().map(str::to_string).collect();
    AppRecord {
        id: id.to_string(),
        name: name.to_string(),
        subtitle: command.first().cloned(),
        command,
        icon: None,
        icon_fallback: None,
    }
}

fn clipboard(id: &str, kind: ClipboardKind, preview: &str) -> ClipboardRecord {
    ClipboardRecord {
        id: id.to_string(),
        kind,
        preview: preview.to_string(),
        image: None,
    }
}

fn search(backend: &DefaultBackend, scope: SearchScope, query: &str) -> trish_api::SearchResponse {
    backend
        .search(&SearchRequest {
            scope,
            query: query.to_string(),
        })
        .unwrap()
}

#[test]
fn searches_ranks_and_resolves_app_icons() {
    let (system, shared) = FakeSystem::new();
    {
        let mut shared = shared.lock().unwrap();
        shared.apps = vec![
            app("Alacritty", "alacritty", "/apps/alacritty"),
            app("Foot", "foot --server", "/apps/foot"),
            app("Fuzzel", "fuzzel", "/apps/fuzzel"),
        ];
        shared
            .icons
            .insert("/apps/foot".to_string(), PathBuf::from("/icons/foot.png"));
    }
    let backend = system.backend();

    let response = search(&backend, SearchScope::Applications, "f");
    assert_eq!(response.status, SearchStatus::Ready);
    assert_eq!(response.scope, SearchScope::Applications);
    assert_eq!(response.query, "f");
    let titles: Vec<_> = response
        .items
        .iter()
        .map(|item| match &item.data {
            ItemData::Application(app) => app.title.as_str(),
            other => panic!("expected an application, got {other:?}"),
        })
        .collect();
    assert_eq!(titles, ["Foot", "Fuzzel"]);

    let first = &response.items[0];
    assert_eq!(first.id, ItemId::new("app:/apps/foot"));
    let ItemData::Application(foot) = &first.data else {
        panic!("expected an application");
    };
    assert_eq!(foot.subtitle.as_deref(), Some("foot"));
    assert_eq!(foot.icon.as_deref(), Some(Path::new("/icons/foot.png")));

    let all = search(&backend, SearchScope::Applications, "");
    assert_eq!(all.items.len(), 3);

    let none = search(&backend, SearchScope::Applications, "missing");
    assert!(none.items.is_empty());
    assert_eq!(none.status, SearchStatus::Empty(EmptyReason::NoMatches));
}

#[test]
fn refresh_reloads_application_catalog() {
    let (system, shared) = FakeSystem::new();
    shared.lock().unwrap().apps = vec![app("Old", "old", "/apps/old")];
    let backend = system.backend();

    assert_eq!(
        search(&backend, SearchScope::Applications, "").items.len(),
        1
    );

    shared
        .lock()
        .unwrap()
        .apps
        .push(app("New", "new", "/apps/new"));
    assert_eq!(
        search(&backend, SearchScope::Applications, "").items.len(),
        1
    );

    backend.refresh(SearchScope::Applications).unwrap();
    let response = search(&backend, SearchScope::Applications, "");
    let titles: Vec<_> = response
        .items
        .iter()
        .filter_map(|item| match &item.data {
            ItemData::Application(app) => Some(app.title.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(titles, ["Old", "New"]);
}

#[test]
fn searches_and_merges_clipboard_history() {
    let (system, shared) = FakeSystem::new();
    shared.lock().unwrap().clipboard_entries = vec![
        clipboard("9", ClipboardKind::Text, "cargo check"),
        clipboard("8", ClipboardKind::Files, "/tmp/a.txt"),
        clipboard("11", ClipboardKind::Images, "/tmp/cat.png"),
        clipboard("10", ClipboardKind::Text, "cargo test"),
    ];
    let backend = system.backend();

    let text = search(&backend, SearchScope::ClipboardHistory, "cargo");
    assert_eq!(text.status, SearchStatus::Ready);
    let ids: Vec<_> = text.items.iter().map(|item| item.id.as_str()).collect();
    assert_eq!(ids, ["clipboard:10", "clipboard:9"]);

    let all = search(&backend, SearchScope::ClipboardHistory, "");
    let ids: Vec<_> = all.items.iter().map(|item| item.id.as_str()).collect();
    assert_eq!(
        ids,
        ["clipboard:11", "clipboard:10", "clipboard:9", "clipboard:8"]
    );

    let no_matches = search(&backend, SearchScope::ClipboardHistory, "zzz");
    assert!(no_matches.items.is_empty());
    assert_eq!(
        no_matches.status,
        SearchStatus::Empty(EmptyReason::NoMatches)
    );
}

#[test]
fn clipboard_empty_states_and_refresh() {
    let (system, shared) = FakeSystem::new();
    let backend = system.backend();

    let history = search(&backend, SearchScope::ClipboardHistory, "");
    assert_eq!(
        history.status,
        SearchStatus::Empty(EmptyReason::ClipboardEmpty)
    );

    shared
        .lock()
        .unwrap()
        .clipboard_entries
        .push(clipboard("1", ClipboardKind::Text, "new text"));

    // Before refresh the backend uses the cached empty snapshot.
    assert_eq!(
        search(&backend, SearchScope::ClipboardHistory, "").status,
        SearchStatus::Empty(EmptyReason::ClipboardEmpty)
    );

    backend.refresh(SearchScope::ClipboardHistory).unwrap();
    let history = search(&backend, SearchScope::ClipboardHistory, "");
    assert_eq!(history.items.len(), 1);
    assert_eq!(history.status, SearchStatus::Ready);
}

#[test]
fn failed_refresh_keeps_previous_snapshot() {
    let (system, shared) = FakeSystem::new();
    {
        let mut shared = shared.lock().unwrap();
        shared.apps = vec![app("Stable", "stable", "/apps/stable")];
        shared.clipboard_entries = vec![clipboard("1", ClipboardKind::Text, "old text")];
    }
    let backend = system.backend();
    assert_eq!(
        search(&backend, SearchScope::Applications, "").items.len(),
        1
    );
    assert_eq!(
        search(&backend, SearchScope::ClipboardHistory, "")
            .items
            .len(),
        1
    );

    {
        let mut shared = shared.lock().unwrap();
        shared.app_error = Some("catalog is temporarily unavailable".to_string());
        shared.clipboard_error = Some("history is temporarily unavailable".to_string());
    }
    assert!(backend.refresh(SearchScope::Applications).is_err());
    assert!(backend.refresh(SearchScope::ClipboardHistory).is_err());

    let apps = search(&backend, SearchScope::Applications, "");
    assert_eq!(apps.items.len(), 1);
    let ItemData::Application(entry) = &apps.items[0].data else {
        panic!("expected an application");
    };
    assert_eq!(entry.title, "Stable");
    let history = search(&backend, SearchScope::ClipboardHistory, "");
    assert_eq!(history.items.len(), 1);
    assert_eq!(history.status, SearchStatus::Ready);
}

#[test]
fn clipboard_items_pass_through_adapter_image_preview() {
    let (system, shared) = FakeSystem::new();
    shared.lock().unwrap().clipboard_entries = vec![ClipboardRecord {
        id: "5".to_string(),
        kind: ClipboardKind::Files,
        preview: "/tmp/cat.PNG".to_string(),
        image: Some(PathBuf::from("/tmp/cat.PNG")),
    }];
    let backend = system.backend();
    let response = search(&backend, SearchScope::ClipboardHistory, "");

    let ItemData::Clipboard(item) = &response.items[0].data else {
        panic!("expected a clipboard entry");
    };
    assert_eq!(item.kind, ClipboardKind::Files);
    assert_eq!(item.preview, "/tmp/cat.PNG");
    assert_eq!(item.image.as_deref(), Some(Path::new("/tmp/cat.PNG")));
}

#[test]
fn activates_applications_and_clipboard_entries() {
    let (system, shared) = FakeSystem::new();
    {
        let mut shared = shared.lock().unwrap();
        shared.apps = vec![app("Demo", "demo --flag", "/apps/demo")];
        shared.clipboard_entries = vec![
            clipboard("2", ClipboardKind::Text, "text"),
            clipboard("3", ClipboardKind::Files, "/tmp/file.txt"),
        ];
        shared.clipboard_contents.insert(
            "2".to_string(),
            ClipboardContent::Text("full text".to_string()),
        );
        shared.clipboard_contents.insert(
            "3".to_string(),
            ClipboardContent::Files(vec![PathBuf::from("/tmp/file.txt")]),
        );
    }
    let backend = system.backend();
    let apps = search(&backend, SearchScope::Applications, "");
    let app_activation = backend.activate(&apps.items[0].id).unwrap();
    assert_eq!(
        app_activation.outcome,
        ActivationOutcome::ApplicationLaunched
    );
    assert_eq!(shared.lock().unwrap().launched, ["/apps/demo"]);

    let history = search(&backend, SearchScope::ClipboardHistory, "");
    let text_id = history
        .items
        .iter()
        .find(
            |item| matches!(&item.data, ItemData::Clipboard(entry) if entry.kind == ClipboardKind::Text),
        )
        .unwrap()
        .id
        .clone();
    let text_activation = backend.activate(&text_id).unwrap();
    assert_eq!(
        text_activation.outcome,
        ActivationOutcome::CopiedToClipboard
    );

    let file_id = history
        .items
        .iter()
        .find(
            |item| matches!(&item.data, ItemData::Clipboard(entry) if entry.kind == ClipboardKind::Files),
        )
        .unwrap()
        .id
        .clone();
    let files_activation = backend.activate(&file_id).unwrap();
    assert_eq!(
        files_activation.outcome,
        ActivationOutcome::CopiedToClipboard
    );
    assert_eq!(
        shared.lock().unwrap().written,
        [
            ClipboardContent::Text("full text".to_string()),
            ClipboardContent::Files(vec![PathBuf::from("/tmp/file.txt")]),
        ]
    );

    let missing = backend
        .activate(&ItemId::new("clipboard:missing"))
        .unwrap_err();
    assert_eq!(
        missing,
        BackendError::NotFound {
            item: ItemId::new("clipboard:missing")
        }
    );
}

#[test]
fn reports_source_and_activation_errors_explicitly() {
    let (system, shared) = FakeSystem::new();
    {
        let mut shared = shared.lock().unwrap();
        shared.app_error = Some("no catalog".to_string());
        shared.clipboard_error = Some("history unavailable".to_string());
    }
    let backend = system.backend();

    let error = backend
        .search(&SearchRequest {
            scope: SearchScope::Applications,
            query: String::new(),
        })
        .unwrap_err();
    assert!(matches!(
        error,
        BackendError::SourceUnavailable {
            source: DataSource::Applications,
            ..
        }
    ));

    let error = backend
        .search(&SearchRequest {
            scope: SearchScope::ClipboardHistory,
            query: String::new(),
        })
        .unwrap_err();
    assert!(matches!(
        error,
        BackendError::SourceUnavailable {
            source: DataSource::Clipboard,
            ..
        }
    ));

    {
        let mut shared = shared.lock().unwrap();
        shared.app_error = None;
        shared.apps.push(app("Demo", "demo", "/apps/demo"));
    }
    let apps = search(&backend, SearchScope::Applications, "");
    shared.lock().unwrap().launch_error = Some("process failed to start".to_string());
    let error = backend.activate(&apps.items[0].id).unwrap_err();
    assert!(matches!(error, BackendError::ActivationFailed { .. }));

    let (system, shared) = FakeSystem::new();
    {
        let mut shared = shared.lock().unwrap();
        shared.clipboard_entries = vec![clipboard("1", ClipboardKind::Text, "text")];
        shared
            .clipboard_contents
            .insert("1".to_string(), ClipboardContent::Text("text".to_string()));
        shared.write_error = Some("clipboard unavailable".to_string());
    }
    let backend = system.backend();
    let history = search(&backend, SearchScope::ClipboardHistory, "");
    let error = backend.activate(&history.items[0].id).unwrap_err();
    assert!(matches!(error, BackendError::ActivationFailed { .. }));
}
