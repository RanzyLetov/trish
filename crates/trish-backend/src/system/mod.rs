//! Порты системной совместимости.
//!
//! Ядро бекенда работает только с этими типами и трейтами. Конкретная ОС
//! подключается через [`SystemPorts`]; для другой среды достаточно заменить
//! реализации портов, не меняя поиск, выдачу и интерфейс.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use trish_api::ClipboardKind;

/// Ошибка системного адаптера.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemError {
    message: String,
}

impl SystemError {
    /// Создаёт ошибку с понятным описанием.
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

/// Запись приложения, полученная от системного каталога.
///
/// Поля не привязаны к формату конкретной ОС: один адаптер может вернуть
/// путь к файлу запуска, другой — идентификатор бандла.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppRecord {
    /// Стабильный в пределах системы идентификатор приложения.
    pub id: String,
    /// Отображаемое имя приложения.
    pub name: String,
    /// Короткая подпись для интерфейса (имя команды, bundle id и т. п.).
    pub subtitle: Option<String>,
    /// Команда запуска, которую интерпретирует только `AppLauncher`.
    pub command: Vec<String>,
    /// Ссылка на иконку для `IconResolver`.
    pub icon: Option<String>,
    /// Запасная ссылка на иконку, если основная не найдена.
    pub icon_fallback: Option<String>,
}

/// Запись истории буфера обмена, полученная от системного источника.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardRecord {
    /// Идентификатор записи во внешнем хранилище.
    pub id: String,
    /// Тип записи.
    pub kind: ClipboardKind,
    /// Однострочный предпросмотр содержимого.
    pub preview: String,
    /// Проверенный адаптером путь к существующей картинке для превью.
    pub image: Option<PathBuf>,
}

/// Содержимое записи буфера обмена в нейтральном к ОС виде.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardContent {
    /// Обычный текст.
    Text(String),
    /// Список путей к файлам или изображениям.
    Files(Vec<PathBuf>),
}

/// Источник списка приложений.
pub trait AppCatalog: Send + Sync {
    /// Возвращает обнаруженные приложения.
    fn list_apps(&self) -> Result<Vec<AppRecord>, SystemError>;
}

/// Поиск файла иконки приложения.
pub trait IconResolver: Send + Sync {
    /// Возвращает путь к существующему файлу иконки, если он найден.
    fn resolve(&self, app: &AppRecord) -> Option<PathBuf>;
}

/// Запуск приложения.
pub trait AppLauncher: Send + Sync {
    /// Запускает приложение в фоне.
    fn launch(&self, app: &AppRecord) -> Result<(), SystemError>;
}

/// История буфера обмена.
pub trait Clipboard: Send + Sync {
    /// Возвращает записи указанного типа.
    fn list(&self, kind: ClipboardKind) -> Result<Vec<ClipboardRecord>, SystemError>;

    /// Возвращает полное содержимое записи или `None`, если её уже нет.
    fn content(
        &self,
        id: &str,
        kind: ClipboardKind,
    ) -> Result<Option<ClipboardContent>, SystemError>;

    /// Записывает структурированное содержимое обратно в буфер обмена.
    fn write(&self, content: &ClipboardContent) -> Result<(), SystemError>;
}

/// Набор системных реализаций, который внедряется в бекенд.
#[derive(Clone)]
pub struct SystemPorts {
    /// Каталог приложений.
    pub apps: Arc<dyn AppCatalog>,
    /// Поиск иконок.
    pub icons: Arc<dyn IconResolver>,
    /// Запуск приложений.
    pub launcher: Arc<dyn AppLauncher>,
    /// История буфера обмена.
    pub clipboard: Arc<dyn Clipboard>,
}

impl SystemPorts {
    /// Собирает набор системных портов.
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
