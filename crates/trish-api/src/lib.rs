//! Публичный контракт между интерфейсом и бекендом Trish.
//!
//! Типы не зависят от GPUI, Wayland и конкретных системных CLI. Их можно
//! передавать как внутри процесса, так и через будущий IPC-транспорт.

use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Непрозрачный идентификатор результата поиска.
///
/// Интерфейс передаёт его обратно в [`Backend::activate`] и не разбирает
/// внутреннее устройство идентификатора.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ItemId(String);

impl ItemId {
    /// Создаёт идентификатор из строкового представления.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Возвращает строковое представление идентификатора.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ItemId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Область поиска.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchScope {
    /// Приложения из системного каталога.
    #[default]
    Applications,
    /// Вся история буфера обмена: текст, файлы и изображения.
    ClipboardHistory,
}

/// Тип записи истории буфера обмена.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipboardKind {
    /// Текстовые записи.
    Text,
    /// Файлы и каталоги.
    Files,
    /// Изображения из буфера обмена.
    Images,
}

/// Запрос на поиск и фильтрацию.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchRequest {
    /// Область, в которой выполняется поиск.
    pub scope: SearchScope,
    /// Строка запроса. Пустая строка возвращает все записи области.
    pub query: String,
}

/// Состояние результата поиска.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchStatus {
    /// В списке есть результаты.
    Ready,
    /// Результатов нет по одной из известных причин.
    Empty(EmptyReason),
}

/// Причина пустого результата.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmptyReason {
    /// В источнике есть данные, но запрос ничего не нашёл.
    NoMatches,
    /// История буфера обмена пуста.
    ClipboardEmpty,
}

/// Полезная нагрузка результата-приложения.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplicationItem {
    /// Отображаемое название приложения.
    pub title: String,
    /// Короткая подпись от системного каталога: имя исполняемого файла,
    /// идентификатор бандла и тому подобное.
    pub subtitle: Option<String>,
    /// Проверенный путь к файлу иконки, если иконка найдена.
    pub icon: Option<PathBuf>,
}

/// Полезная нагрузка результата из истории буфера обмена.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardItem {
    /// Тип записи.
    pub kind: ClipboardKind,
    /// Однострочный предпросмотр записи.
    pub preview: String,
    /// Проверенный путь к существующей картинке для превью.
    pub image: Option<PathBuf>,
}

/// Смысловые данные результата.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ItemData {
    /// Приложение.
    Application(ApplicationItem),
    /// Запись истории буфера обмена.
    Clipboard(ClipboardItem),
}

/// Один элемент выдачи бекенда.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResultItem {
    /// Идентификатор для активации результата.
    pub id: ItemId,
    /// Смысловые данные для отображения.
    pub data: ItemData,
}

/// Ответ на [`SearchRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchResponse {
    /// Область, для которой построен ответ.
    pub scope: SearchScope,
    /// Запрос, для которого построен ответ.
    pub query: String,
    /// Упорядоченный список результатов.
    pub items: Vec<ResultItem>,
    /// Состояние выдачи.
    pub status: SearchStatus,
}

/// Результат активации элемента.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Activation {
    /// Активированный элемент.
    pub item: ItemId,
    /// Что именно произошло.
    pub outcome: ActivationOutcome,
}

/// Выполненное действие активации.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivationOutcome {
    /// Приложение запущено.
    ApplicationLaunched,
    /// Запись скопирована обратно в буфер обмена.
    CopiedToClipboard,
}

/// Источник системных данных, который не смог ответить.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataSource {
    /// Каталог приложений.
    Applications,
    /// История буфера обмена.
    Clipboard,
}

/// Типизированная ошибка бекенда.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BackendError {
    /// Системный источник недоступен или вернул ошибку.
    SourceUnavailable {
        /// Какой источник не ответил.
        source: DataSource,
        /// Подробности от системного адаптера.
        message: String,
    },
    /// Запрошенный элемент больше не существует.
    NotFound {
        /// Идентификатор отсутствующего элемента.
        item: ItemId,
    },
    /// Не удалось выполнить действие над элементом.
    ActivationFailed {
        /// Элемент, который активировали.
        item: ItemId,
        /// Понятное описание ошибки.
        message: String,
    },
    /// Внутренняя ошибка бекенда.
    Internal {
        /// Подробности внутренней ошибки.
        message: String,
    },
}

impl fmt::Display for BackendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SourceUnavailable {
                source: DataSource::Applications,
                message,
            } => write!(f, "не удалось загрузить приложения: {message}"),
            Self::SourceUnavailable {
                source: DataSource::Clipboard,
                message,
            } => write!(f, "не удалось загрузить историю буфера обмена: {message}"),
            Self::NotFound { item } => write!(f, "результат «{item}» больше недоступен"),
            Self::ActivationFailed { message, .. } => f.write_str(message),
            Self::Internal { message } => write!(f, "внутренняя ошибка: {message}"),
        }
    }
}

impl std::error::Error for BackendError {}

/// Интерфейс бекенда, которым пользуется фронтенд.
pub trait Backend: Send + Sync {
    /// Принудительно перечитывает указанную область из системного источника.
    fn refresh(&self, scope: SearchScope) -> Result<(), BackendError>;

    /// Выполняет поиск по уже загруженным данным, загружая их при первом обращении.
    fn search(&self, request: &SearchRequest) -> Result<SearchResponse, BackendError>;

    /// Выполняет основное действие элемента: запуск приложения или копирование.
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
                    message: "нет доступа".to_string(),
                },
                json!({
                    "kind": "source_unavailable",
                    "source": "applications",
                    "message": "нет доступа"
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
                    message: "не запустилось".to_string(),
                },
                json!({
                    "kind": "activation_failed",
                    "item": "app:demo",
                    "message": "не запустилось"
                }),
            ),
            (
                BackendError::Internal {
                    message: "сбой".to_string(),
                },
                json!({
                    "kind": "internal",
                    "message": "сбой"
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
