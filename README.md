# Trish Core

Ядро лаунчера приложений Trish: публичный контракт и независимый от ОС и UI
бекенд поиска, ранжирования и активации результатов.

Репозиторий содержит только ядро. Интерфейс, Wayland-оболочка, системный
адаптер и IPC-демон живут в отдельных проектах и подключают ядро как
Cargo-зависимость.

## Структура проекта

```text
.
├── Cargo.toml                  # workspace
├── README.md
├── docs/
│   └── architecture.md         # устройство ядра и портов
└── crates/
    ├── trish-api/              # публичный контракт без ОС и UI
    │   └── src/lib.rs          # Backend, SearchRequest/Response, ResultItem, ошибки
    └── trish-backend/          # ядро без зависимости от ОС
        ├── src/
        │   ├── backend.rs      # DefaultBackend: поиск, кэши, активация
        │   ├── search.rs       # фильтрация и ранжирование
        │   ├── system/mod.rs   # порты AppCatalog, IconResolver, AppLauncher, Clipboard
        │   └── lib.rs
        └── tests/              # тесты бекенда с поддельными портами
```

## Зависимости

`trish-api` зависит только от `serde`. `trish-backend` зависит только от
`trish-api`. Ни ОС, ни UI-фреймворков, ни внешних утилит в ядре нет.

## Сборка и тесты

```sh
cargo test --workspace
cargo test -p trish-backend
```

## Использование

Ядро работает с системой только через порты `trish_backend::system`:
`AppCatalog`, `IconResolver`, `AppLauncher`, `Clipboard`. Системный адаптер
реализует эти трейты и собирает `SystemPorts`, после чего передаёт его в
`DefaultBackend`:

```rust
use std::sync::Arc;
use trish_backend::{DefaultBackend, SystemPorts};

let ports = SystemPorts::new(apps, icons, launcher, clipboard);
let backend = DefaultBackend::new(ports);
```

Дальше потребитель (UI, демон, CLI) работает с бекендом через трейт
`trish_api::Backend`: `search`, `refresh`, `activate`. Типы контракта
сериализуются через `serde` и пригодны для передачи через IPC.

## Порты

| Порт | Ответственность |
|------|-----------------|
| `AppCatalog` | список приложений (`AppRecord`) |
| `IconResolver` | путь к существующему файлу иконки |
| `AppLauncher` | запуск приложения (`AppRecord::command`) |
| `Clipboard` | список истории (`ClipboardRecord`), чтение и запись `ClipboardContent` |

## Документация

Подробное описание контракта, потоков данных и инвариантов —
в [`docs/architecture.md`](docs/architecture.md).
