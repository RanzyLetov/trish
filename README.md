# Trish Core

The core of the Trish application launcher: the public contract and an
OS- and UI-independent backend for searching, ranking, and activating results.

This repository contains only the core. The interface, Wayland shell, system
adapter, and IPC daemon live in separate projects and depend on the core as a
Cargo dependency.

## Project structure

```text
.
├── Cargo.toml                  # workspace
├── README.md
├── docs/
│   └── architecture.md         # core architecture and ports
└── crates/
    ├── trish-api/              # public contract without OS or UI
    │   └── src/lib.rs          # Backend, SearchRequest/Response, ResultItem, errors
    └── trish-backend/          # OS-independent core
        ├── src/
        │   ├── backend.rs      # DefaultBackend: search, caches, activation
        │   ├── search.rs       # filtering and ranking
        │   ├── system/mod.rs   # AppCatalog, IconResolver, AppLauncher, Clipboard ports
        │   └── lib.rs
        └── tests/              # backend tests with fake ports
```

## Dependencies

`trish-api` depends only on `serde`. `trish-backend` depends only on
`trish-api`. There is no OS code, no UI frameworks, and no external utilities
in the core.

## Build and tests

```sh
cargo test --workspace
cargo test -p trish-backend
```

## Usage

The core interacts with the system only through the
`trish_backend::system` ports: `AppCatalog`, `IconResolver`, `AppLauncher`,
`Clipboard`. A system adapter implements these traits and assembles
`SystemPorts`, then passes it to `DefaultBackend`:

```rust
use std::sync::Arc;
use trish_backend::{DefaultBackend, SystemPorts};

let ports = SystemPorts::new(apps, icons, launcher, clipboard);
let backend = DefaultBackend::new(ports);
```

The consumer (UI, daemon, CLI) then works with the backend through the
`trish_api::Backend` trait: `search`, `refresh`, `activate`. Contract types
are serialized with `serde` and are suitable for transmission over IPC.

## Ports

| Port | Responsibility |
|------|----------------|
| `AppCatalog` | list of applications (`AppRecord`) |
| `IconResolver` | path to an existing icon file |
| `AppLauncher` | launch an application (`AppRecord::command`) |
| `Clipboard` | history list (`ClipboardRecord`), reading and writing `ClipboardContent` |

## Documentation

See [`docs/architecture.md`](docs/architecture.md) for a detailed description
of the contract, data flows, and invariants.
