# Trish Core

The core of the Trish application launcher: the public contract, an
OS- and UI-independent backend for searching, ranking, and activating results,
and a Linux daemon with system ports.

The interface and Wayland shell live in separate projects and depend on this
repository as a Cargo dependency.

## Project structure

```text
.
├── Cargo.toml                  # workspace
├── README.md
├── docs/
│   └── architecture.md         # core architecture and ports
├── packaging/
│   └── systemd/
│       └── trish-backendd.service
└── crates/
    ├── trish-api/              # public contract without OS or UI
    │   └── src/lib.rs          # Backend, SearchRequest/Response, ResultItem, errors
    ├── trish-backend/          # OS-independent core
    │   ├── src/
    │   │   ├── backend.rs      # DefaultBackend: search, caches, activation
    │   │   ├── search.rs       # filtering and ranking
    │   │   ├── system/mod.rs   # AppCatalog, IconResolver, AppLauncher, Clipboard ports
    │   │   └── lib.rs
    │   └── tests/              # backend tests with fake ports
    ├── trish-platform-linux/   # Linux ports: .desktop apps, icons, launch, stash/wl-copy
    └── trish-backendd/         # JSON-over-Unix-socket daemon
        └── src/
            ├── lib.rs          # protocol, server, socket management
            └── main.rs         # daemon entry point
```

## Dependencies

`trish-api` depends only on `serde`. `trish-backend` depends only on
`trish-api`. There is no OS code, no UI frameworks, and no external utilities
in the core.

The daemon depends on the core plus `serde_json`, `signal-hook`, and
`trish-platform-linux`. On Wayland, the Linux adapter uses external tools at
runtime:

- `stash` — clipboard history (`stash --daemon` must be running to record it);
- `wl-copy` — writing text, files, and images back to the clipboard;
- a terminal emulator (`xdg-terminal-exec`, `x-terminal-emulator`, `foot`,
  `alacritty`, etc.) for `.desktop` entries with `Terminal=true`.

## Build and tests

```sh
cargo test --workspace
cargo test -p trish-backend
cargo build -p trish-backendd --release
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

## Daemon

`trish-backendd` keeps the backend warm in the background and serves it over a
Unix socket using one JSON request per line.

```sh
cargo run -p trish-backendd
# or after install:
trish-backendd [--socket <path>]
```

By default the socket is `$XDG_RUNTIME_DIR/trish/trish.sock`, or
`$TMPDIR/trish-<uid>/trish.sock` when `XDG_RUNTIME_DIR` is unset. Override it
with `--socket <path>` or the `TRISH_SOCKET` environment variable. The daemon
refuses to start if another instance is already listening, cleans up a stale
socket, and removes its socket on `SIGTERM`/`SIGINT`.

Requests:

```json
{"method":"ping"}
{"method":"search","scope":"applications","query":"fire"}
{"method":"refresh","scope":"clipboard_history"}
{"method":"activate","id":"app:firefox.desktop"}
```

Successful response:

```json
{"ok":true,"result":{ ... }}
```

Error response:

```json
{"ok":false,"error":{"kind":"not_found","item":"..."}}
```

The response types are defined by `trish-api` and serialized identically by
all frontends.

### Running in the background with systemd

The daemon runs in the foreground and is meant to be supervised by a systemd
user service:

```sh
cargo install --path crates/trish-backendd
install -Dm644 packaging/systemd/trish-backendd.service \
  ~/.config/systemd/user/trish-backendd.service
systemctl --user daemon-reload
systemctl --user enable --now trish-backendd
systemctl --user status trish-backendd
journalctl --user -u trish-backendd -f
```

The unit expects the binary in `~/.cargo/bin/trish-backendd`; adjust
`ExecStart` if it is installed elsewhere. Clipboard history also requires the
stash watcher (`stash --daemon`) to be running in the same user session.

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
