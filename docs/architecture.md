# Trish Core Architecture

The core consists of two Cargo packages and depends on neither an OS, nor a UI,
nor specific system CLIs:

```text
crates/
├── trish-api/             # contract: requests, results, errors, Backend trait
└── trish-backend/         # core: search, caches, activation, system ports
```

Dependencies point strictly in one direction: `trish-backend` uses `trish-api`,
and `trish-api` depends only on `serde`. `serde_json` is only used to verify the
JSON contract in tests.

## Data flow

1. An external system adapter implements the `trish_backend::system` ports and
   assembles them into `SystemPorts`.
2. `DefaultBackend::new(ports)` creates a backend with lazy caches for the
   application catalog and clipboard history.
3. The consumer calls `Backend::search`/`Backend::refresh`. On first access the
   backend loads the required snapshot through the ports, caches it, and
   performs search, ranking, and filtering in memory.
4. On activation the consumer passes an `ItemId` to `Backend::activate`. The
   backend decides whether to launch an application through `AppLauncher` or
   copy an entry back to the clipboard through `Clipboard`.
5. Source errors do not turn into an empty list: the backend returns a
   `BackendError`, and the consumer displays the error.

## `trish-api` contract

- `SearchRequest { scope, query }` and `SearchScope` (`Applications`,
  `ClipboardHistory`).
- `SearchResponse { scope, query, items, status }`.
- `SearchStatus::Empty` distinguishes `NoMatches` and `ClipboardEmpty`.
- `ResultItem { id, data }`, where `data` is `Application(ApplicationItem)` or
  `Clipboard(ClipboardItem)`. `ApplicationItem` contains `title`, an optional
  `subtitle`, and an `icon` path; `ClipboardItem` contains `kind`, `preview`,
  and a ready, verified `image` path.
- `Activation` with the outcome `ApplicationLaunched` or `CopiedToClipboard`.
- `BackendError` with the variants `SourceUnavailable`, `NotFound`,
  `ActivationFailed`, `Internal`; all data-carrying variants are struct variants
  so errors serialize correctly to JSON.

Contract types are serialized with `serde`, and field and variant names are
fixed by JSON tests. This lets the core be used both in-process and over an IPC
transport (for example, JSON over a Unix socket).

## System ports

`trish_backend::system` defines small traits and OS-neutral types:

| Port | Responsibility |
|------|----------------|
| `AppCatalog` | application list (`AppRecord`) |
| `IconResolver` | path to an existing icon file |
| `AppLauncher` | launching an application (`AppRecord::command`) |
| `Clipboard` | history list (`ClipboardRecord`), reading and writing `ClipboardContent` |

`AppRecord` contains a stable `id`, a name, an optional short subtitle, a launch
command, and two icon references — primary and fallback. `ClipboardRecord`
arrives from the adapter with a single-line `preview` and a verified `image`
already set, while `ClipboardContent` is represented by the variants
`Text(String)` and `Files(Vec<PathBuf>)`. The core does not parse system formats
and does not know how the application catalog or clipboard of a particular OS is
structured.

`SystemPorts` assembles the four implementations into `Arc<dyn ...>`.
`DefaultBackend` accepts the ports through its constructor, so tests substitute
the system with in-memory implementations, and replacing a data source requires
only a new adapter.

## Boundary with adapters and the interface

The core contains no UI, Wayland, process launching, or external utility code.
Alongside the core, the repository contains the Linux adapter
`trish-platform-linux` (`.desktop` files, icons, process launching, clipboard
history through `stash` and `wl-copy`) and the IPC daemon `trish-backendd`
(JSON over a Unix socket). The interface remains a separate project and depends
on `trish-api`/`trish-backend` as dependencies. This allows the core to be
reused across frontends and platforms without changing the core code.

## Testing

- `crates/trish-api` verifies the JSON shape of requests, responses, activation,
  and errors.
- `crates/trish-backend/tests/backend.rs` verifies search, ranking, history
  merging, preview forwarding, activation, cache refresh, and explicit errors
  through fake system ports.
