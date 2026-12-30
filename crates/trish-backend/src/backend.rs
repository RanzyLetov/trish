//! Реализация бекенда поверх внедрённых системных портов.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};

use trish_api::{
    Activation, ActivationOutcome, ApplicationItem, Backend, BackendError, ClipboardItem,
    ClipboardKind, DataSource, EmptyReason, ItemData, ItemId, ResultItem, SearchRequest,
    SearchResponse, SearchScope, SearchStatus,
};

use crate::search;
use crate::system::{AppRecord, ClipboardRecord, SystemPorts};

/// Бекенд лаунчера с ленивой загрузкой и кэшированием каталогов.
pub struct DefaultBackend {
    ports: SystemPorts,
    state: RwLock<Inner>,
    apps_load: Mutex<()>,
    clipboard_load: Mutex<()>,
    icon_cache: RwLock<HashMap<String, Option<PathBuf>>>,
}

#[derive(Default)]
struct Inner {
    apps: Option<Arc<AppSnapshot>>,
    clipboard: Option<Arc<ClipboardSnapshot>>,
}

struct AppSnapshot {
    entries: Vec<AppEntry>,
    index: HashMap<ItemId, usize>,
}

struct AppEntry {
    id: ItemId,
    record: AppRecord,
    name_lc: String,
}

struct ClipboardSnapshot {
    entries: Vec<ClipboardEntry>,
    index: HashMap<ItemId, usize>,
}

struct ClipboardEntry {
    id: ItemId,
    record: ClipboardRecord,
    preview_lc: String,
}

const CLIPBOARD_KINDS: [ClipboardKind; 3] = [
    ClipboardKind::Text,
    ClipboardKind::Files,
    ClipboardKind::Images,
];

impl DefaultBackend {
    /// Создаёт бекенд с заданным набором системных реализаций.
    pub fn new(ports: SystemPorts) -> Self {
        Self {
            ports,
            state: RwLock::new(Inner::default()),
            apps_load: Mutex::new(()),
            clipboard_load: Mutex::new(()),
            icon_cache: RwLock::new(HashMap::new()),
        }
    }

    fn read_state(&self) -> Result<RwLockReadGuard<'_, Inner>, BackendError> {
        self.state.read().map_err(|_| BackendError::Internal {
            message: "состояние бекенда повреждено".to_string(),
        })
    }

    fn write_state(&self) -> Result<RwLockWriteGuard<'_, Inner>, BackendError> {
        self.state.write().map_err(|_| BackendError::Internal {
            message: "состояние бекенда повреждено".to_string(),
        })
    }

    fn lock_apps_load(&self) -> Result<MutexGuard<'_, ()>, BackendError> {
        self.apps_load.lock().map_err(|_| BackendError::Internal {
            message: "блокировка загрузки приложений повреждена".to_string(),
        })
    }

    fn lock_clipboard_load(&self) -> Result<MutexGuard<'_, ()>, BackendError> {
        self.clipboard_load
            .lock()
            .map_err(|_| BackendError::Internal {
                message: "блокировка загрузки буфера обмена повреждена".to_string(),
            })
    }

    fn load_apps(&self) -> Result<AppSnapshot, BackendError> {
        let records =
            self.ports
                .apps
                .list_apps()
                .map_err(|err| BackendError::SourceUnavailable {
                    source: DataSource::Applications,
                    message: err.to_string(),
                })?;
        Ok(build_app_snapshot(records))
    }

    fn load_clipboard(&self) -> Result<ClipboardSnapshot, BackendError> {
        // Разные виды истории читаются независимо, поэтому запускаем
        // внешние вызовы параллельно и склеиваем результаты в исходном
        // порядке видов — это сохраняет приоритет при одинаковых id.
        let results = std::thread::scope(|scope| {
            let clipboard = &self.ports.clipboard;
            let handles: Vec<_> = CLIPBOARD_KINDS
                .iter()
                .map(|kind| {
                    let kind = *kind;
                    scope.spawn(move || clipboard.list(kind))
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join())
                .collect::<Vec<_>>()
        });

        let mut records = Vec::new();
        for (kind, result) in CLIPBOARD_KINDS.into_iter().zip(results) {
            match result {
                Ok(Ok(list)) => records.extend(list),
                Ok(Err(err)) => {
                    return Err(BackendError::SourceUnavailable {
                        source: DataSource::Clipboard,
                        message: err.to_string(),
                    });
                }
                Err(_) => {
                    return Err(BackendError::SourceUnavailable {
                        source: DataSource::Clipboard,
                        message: format!("сбой чтения истории буфера обмена ({kind:?})"),
                    });
                }
            }
        }

        Ok(build_clipboard_snapshot(merge_history(records)))
    }

    fn ensure_apps(&self) -> Result<Arc<AppSnapshot>, BackendError> {
        if let Some(snapshot) = { self.read_state()?.apps.clone() } {
            return Ok(snapshot);
        }
        let _guard = self.lock_apps_load()?;
        if let Some(snapshot) = { self.read_state()?.apps.clone() } {
            return Ok(snapshot);
        }
        let snapshot = Arc::new(self.load_apps()?);
        self.write_state()?.apps = Some(Arc::clone(&snapshot));
        Ok(snapshot)
    }

    fn ensure_clipboard(&self) -> Result<Arc<ClipboardSnapshot>, BackendError> {
        if let Some(snapshot) = { self.read_state()?.clipboard.clone() } {
            return Ok(snapshot);
        }
        let _guard = self.lock_clipboard_load()?;
        if let Some(snapshot) = { self.read_state()?.clipboard.clone() } {
            return Ok(snapshot);
        }
        let snapshot = Arc::new(self.load_clipboard()?);
        self.write_state()?.clipboard = Some(Arc::clone(&snapshot));
        Ok(snapshot)
    }

    fn resolve_icon(&self, record: &AppRecord) -> Option<PathBuf> {
        if let Some(cached) = self
            .icon_cache
            .read()
            .ok()
            .and_then(|cache| cache.get(&record.id).cloned())
        {
            return cached;
        }
        let resolved = self.ports.icons.resolve(record);
        if let Ok(mut cache) = self.icon_cache.write() {
            cache.insert(record.id.clone(), resolved.clone());
        }
        resolved
    }

    fn search_applications(
        &self,
        snapshot: &AppSnapshot,
        request: &SearchRequest,
        query: &str,
    ) -> SearchResponse {
        let ranked: Vec<&AppEntry> = if query.is_empty() {
            snapshot.entries.iter().collect()
        } else {
            search::rank(&snapshot.entries, query, usize::MAX, |entry| {
                entry.name_lc.as_str()
            })
        };
        let items: Vec<ResultItem> = ranked
            .into_iter()
            .map(|entry| ResultItem {
                id: entry.id.clone(),
                data: ItemData::Application(ApplicationItem {
                    title: entry.record.name.clone(),
                    subtitle: entry.record.subtitle.clone(),
                    icon: self.resolve_icon(&entry.record),
                }),
            })
            .collect();
        let status = if items.is_empty() {
            SearchStatus::Empty(EmptyReason::NoMatches)
        } else {
            SearchStatus::Ready
        };

        SearchResponse {
            scope: request.scope,
            query: request.query.clone(),
            items,
            status,
        }
    }

    fn search_clipboard(
        &self,
        snapshot: &ClipboardSnapshot,
        request: &SearchRequest,
        query: &str,
    ) -> SearchResponse {
        let mut items = Vec::new();
        for entry in &snapshot.entries {
            if !query.is_empty() && !entry.preview_lc.contains(query) {
                continue;
            }
            items.push(ResultItem {
                id: entry.id.clone(),
                data: ItemData::Clipboard(ClipboardItem {
                    kind: entry.record.kind,
                    preview: entry.record.preview.clone(),
                    image: entry.record.image.clone(),
                }),
            });
        }

        let status = if !items.is_empty() {
            SearchStatus::Ready
        } else if snapshot.entries.is_empty() {
            SearchStatus::Empty(EmptyReason::ClipboardEmpty)
        } else {
            SearchStatus::Empty(EmptyReason::NoMatches)
        };

        SearchResponse {
            scope: request.scope,
            query: request.query.clone(),
            items,
            status,
        }
    }
}

impl Backend for DefaultBackend {
    fn refresh(&self, scope: SearchScope) -> Result<(), BackendError> {
        match scope {
            SearchScope::Applications => {
                let _guard = self.lock_apps_load()?;
                let snapshot = Arc::new(self.load_apps()?);
                self.write_state()?.apps = Some(snapshot);
                if let Ok(mut cache) = self.icon_cache.write() {
                    cache.clear();
                }
            }
            SearchScope::ClipboardHistory => {
                let _guard = self.lock_clipboard_load()?;
                let snapshot = Arc::new(self.load_clipboard()?);
                self.write_state()?.clipboard = Some(snapshot);
            }
        }
        Ok(())
    }

    fn search(&self, request: &SearchRequest) -> Result<SearchResponse, BackendError> {
        let query = request.query.trim().to_lowercase();
        match request.scope {
            SearchScope::Applications => {
                let snapshot = self.ensure_apps()?;
                Ok(self.search_applications(&snapshot, request, &query))
            }
            SearchScope::ClipboardHistory => {
                let snapshot = self.ensure_clipboard()?;
                Ok(self.search_clipboard(&snapshot, request, &query))
            }
        }
    }

    fn activate(&self, id: &ItemId) -> Result<Activation, BackendError> {
        let app = {
            let state = self.read_state()?;
            state.apps.as_ref().and_then(|snapshot| {
                snapshot
                    .index
                    .get(id)
                    .and_then(|&index| snapshot.entries.get(index))
                    .map(|entry| entry.record.clone())
            })
        };
        if let Some(record) = app {
            let title = record.name.clone();
            self.ports
                .launcher
                .launch(&record)
                .map_err(|err| BackendError::ActivationFailed {
                    item: id.clone(),
                    message: format!("не удалось запустить «{title}»: {err}"),
                })?;
            return Ok(Activation {
                item: id.clone(),
                outcome: ActivationOutcome::ApplicationLaunched,
            });
        }

        let clipboard_record = {
            let state = self.read_state()?;
            state.clipboard.as_ref().and_then(|snapshot| {
                snapshot
                    .index
                    .get(id)
                    .and_then(|&index| snapshot.entries.get(index))
                    .map(|entry| entry.record.clone())
            })
        };
        if let Some(record) = clipboard_record {
            let content = self
                .ports
                .clipboard
                .content(&record.id, record.kind)
                .map_err(|err| BackendError::ActivationFailed {
                    item: id.clone(),
                    message: format!("не удалось прочитать запись буфера обмена: {err}"),
                })?;
            let Some(content) = content else {
                return Err(BackendError::ActivationFailed {
                    item: id.clone(),
                    message: "запись не найдена в истории буфера обмена".to_string(),
                });
            };
            self.ports
                .clipboard
                .write(&content)
                .map_err(|err| BackendError::ActivationFailed {
                    item: id.clone(),
                    message: format!("не удалось скопировать в буфер обмена: {err}"),
                })?;
            return Ok(Activation {
                item: id.clone(),
                outcome: ActivationOutcome::CopiedToClipboard,
            });
        }

        Err(BackendError::NotFound { item: id.clone() })
    }
}

fn build_app_snapshot(records: Vec<AppRecord>) -> AppSnapshot {
    let entries: Vec<AppEntry> = records
        .into_iter()
        .map(|record| AppEntry {
            id: ItemId::new(format!("app:{}", record.id)),
            name_lc: record.name.to_lowercase(),
            record,
        })
        .collect();
    let mut index = HashMap::with_capacity(entries.len());
    for (position, entry) in entries.iter().enumerate() {
        index.entry(entry.id.clone()).or_insert(position);
    }
    AppSnapshot { entries, index }
}

fn build_clipboard_snapshot(records: Vec<ClipboardRecord>) -> ClipboardSnapshot {
    let entries: Vec<ClipboardEntry> = records
        .into_iter()
        .map(|record| ClipboardEntry {
            id: ItemId::new(format!("clipboard:{}", record.id)),
            preview_lc: record.preview.to_lowercase(),
            record,
        })
        .collect();
    let mut index = HashMap::with_capacity(entries.len());
    for (position, entry) in entries.iter().enumerate() {
        index.entry(entry.id.clone()).or_insert(position);
    }
    ClipboardSnapshot { entries, index }
}

fn merge_history(records: Vec<ClipboardRecord>) -> Vec<ClipboardRecord> {
    let mut keyed: Vec<(u64, ClipboardRecord)> = records
        .into_iter()
        .map(|record| (record.id.parse::<u64>().unwrap_or(0), record))
        .collect();
    // Сортировка стабильная: при равных числовых id сохраняется исходный
    // порядок (сначала записи из более приоритетного вида истории).
    keyed.sort_by_key(|record| std::cmp::Reverse(record.0));
    let mut seen = HashSet::with_capacity(keyed.len());
    keyed
        .into_iter()
        .filter_map(|(_, record)| seen.insert(record.id.clone()).then_some(record))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: &str, kind: ClipboardKind, preview: &str) -> ClipboardRecord {
        ClipboardRecord {
            id: id.to_string(),
            kind,
            preview: preview.to_string(),
            image: None,
        }
    }

    #[test]
    fn mixed_history_preserves_types_and_numeric_order() {
        let entries = merge_history(vec![
            record("9", ClipboardKind::Text, "/tmp/a.txt"),
            record("10", ClipboardKind::Files, "/tmp/a.txt"),
            record("8", ClipboardKind::Images, "/tmp/a.png"),
            record("10", ClipboardKind::Text, "дубль"),
        ]);
        assert_eq!(
            entries
                .iter()
                .map(|entry| (entry.id.as_str(), entry.kind))
                .collect::<Vec<_>>(),
            [
                ("10", ClipboardKind::Files),
                ("9", ClipboardKind::Text),
                ("8", ClipboardKind::Images)
            ]
        );
    }
}
