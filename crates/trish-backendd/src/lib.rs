//! Trish daemon JSON-over-Unix-socket server.
//!
//! The library part contains the protocol, connection handling, and socket
//! management; `main.rs` only wires the system ports and handles signals.

use std::env;
use std::fs;
use std::io::{self, BufRead, BufReader, ErrorKind, Write};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use trish_api::{Backend, BackendError, ItemId, SearchRequest, SearchScope};

/// Request from the interface to the daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum Request {
    /// Check whether the daemon is available.
    Ping,
    /// Reload a scope from the system source.
    Refresh {
        /// Search scope.
        scope: SearchScope,
    },
    /// Perform a search.
    Search {
        /// Search scope.
        scope: SearchScope,
        /// Query string.
        query: String,
    },
    /// Activate a result item.
    Activate {
        /// Item identifier.
        id: ItemId,
    },
}

/// Daemon response. Success carries `result`, an error carries `error`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    /// Whether the operation succeeded.
    pub ok: bool,
    /// JSON result of the operation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    /// Typed backend error.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<BackendError>,
}

impl Response {
    fn success<T: Serialize>(value: T) -> Self {
        match serde_json::to_value(value) {
            Ok(result) => Self {
                ok: true,
                result: Some(result),
                error: None,
            },
            Err(err) => Self::failure(BackendError::Internal {
                message: format!("failed to serialize response: {err}"),
            }),
        }
    }

    fn failure(error: BackendError) -> Self {
        Self {
            ok: false,
            result: None,
            error: Some(error),
        }
    }
}

/// Handles a single request against the backend.
pub fn handle_request(backend: &dyn Backend, request: Request) -> Response {
    match request {
        Request::Ping => Response::success(json!({ "pong": true })),
        Request::Refresh { scope } => match backend.refresh(scope) {
            Ok(()) => Response::success(json!({ "scope": scope })),
            Err(error) => Response::failure(error),
        },
        Request::Search { scope, query } => {
            let request = SearchRequest { scope, query };
            match backend.search(&request) {
                Ok(response) => Response::success(response),
                Err(error) => Response::failure(error),
            }
        }
        Request::Activate { id } => match backend.activate(&id) {
            Ok(activation) => Response::success(activation),
            Err(error) => Response::failure(error),
        },
    }
}

fn handle_line(backend: &dyn Backend, line: &str) -> Option<Response> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let response = match serde_json::from_str::<Request>(line) {
        Ok(request) => handle_request(backend, request),
        Err(err) => Response::failure(BackendError::Internal {
            message: format!("invalid request: {err}"),
        }),
    };
    Some(response)
}

/// Serves a single connection: one JSON request per line.
pub fn serve_connection(backend: Arc<dyn Backend>, stream: UnixStream) {
    let Ok(reader_stream) = stream.try_clone() else {
        return;
    };
    let reader = BufReader::new(reader_stream);
    let mut writer = stream;

    for line in reader.lines() {
        let Ok(line) = line else {
            break;
        };
        let Some(response) = handle_line(backend.as_ref(), &line) else {
            continue;
        };
        let Ok(mut encoded) = serde_json::to_vec(&response) else {
            break;
        };
        encoded.push(b'\n');
        if writer.write_all(&encoded).is_err() || writer.flush().is_err() {
            break;
        }
    }
}

/// Accepts connections until `shutdown` becomes `true`.
///
/// Each connection is served on a separate thread. The listening socket is put
/// into non-blocking mode so the shutdown flag is observed without a separate
/// thread.
pub fn serve_listener(
    listener: UnixListener,
    backend: Arc<dyn Backend>,
    shutdown: Arc<AtomicBool>,
) -> io::Result<()> {
    listener.set_nonblocking(true)?;
    while !shutdown.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, _)) => {
                if let Err(err) = stream.set_nonblocking(false) {
                    eprintln!("trish-backendd: failed to configure connection: {err}");
                    continue;
                }
                let backend = Arc::clone(&backend);
                thread::spawn(move || serve_connection(backend, stream));
            }
            Err(err) if err.kind() == ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(20));
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => {}
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

/// Default socket path: `$XDG_RUNTIME_DIR/trish/trish.sock`, or
/// `<tmp>/trish-<uid>/trish.sock` when it is unset.
pub fn default_socket_path() -> io::Result<PathBuf> {
    if let Some(runtime) = env::var_os("XDG_RUNTIME_DIR").filter(|value| !value.is_empty()) {
        let runtime = PathBuf::from(runtime);
        if runtime.is_absolute() {
            return Ok(runtime.join("trish").join("trish.sock"));
        }
    }
    let uid = unsafe { libc::getuid() };
    let base = env::var_os("TMPDIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    Ok(base.join(format!("trish-{uid}")).join("trish.sock"))
}

/// Chooses the socket path: a CLI argument takes precedence over
/// `TRISH_SOCKET`, then the default value.
pub fn resolve_socket_path(cli: Option<PathBuf>) -> io::Result<PathBuf> {
    if let Some(path) = cli {
        return Ok(path);
    }
    if let Some(path) = env::var_os("TRISH_SOCKET").filter(|value| !value.is_empty()) {
        return Ok(PathBuf::from(path));
    }
    default_socket_path()
}

/// Binds the listening socket, removing only a socket that is definitely dead.
///
/// If another daemon is already listening on the path, returns an `AddrInUse`
/// error; if the path is occupied by a regular file, returns `AlreadyExists`.
pub fn bind_socket(path: &Path) -> io::Result<UnixListener> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
        && !parent.exists()
    {
        fs::create_dir_all(parent)?;
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
    }
    if let Ok(metadata) = fs::symlink_metadata(path) {
        if !metadata.file_type().is_socket() {
            return Err(io::Error::new(
                ErrorKind::AlreadyExists,
                format!("path {} is not a socket", path.display()),
            ));
        }
        match UnixStream::connect(path) {
            Ok(_) => {
                return Err(io::Error::new(
                    ErrorKind::AddrInUse,
                    format!("a daemon is already listening on {}", path.display()),
                ));
            }
            Err(err)
                if matches!(
                    err.kind(),
                    ErrorKind::ConnectionRefused | ErrorKind::NotFound | ErrorKind::ConnectionReset
                ) =>
            {
                fs::remove_file(path)?;
            }
            Err(err) => return Err(err),
        }
    }
    let listener = UnixListener::bind(path)?;
    if let Err(err) = fs::set_permissions(path, fs::Permissions::from_mode(0o600)) {
        let _ = fs::remove_file(path);
        return Err(err);
    }
    Ok(listener)
}

/// Removes the socket file if it exists and is a socket.
pub fn cleanup_socket(path: &Path) {
    if let Ok(metadata) = fs::symlink_metadata(path)
        && metadata.file_type().is_socket()
    {
        let _ = fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufReader, Write};
    use std::sync::atomic::AtomicBool;
    use std::time::{SystemTime, UNIX_EPOCH};
    use trish_api::{Activation, ActivationOutcome, EmptyReason, SearchResponse, SearchStatus};

    struct TestBackend;

    impl Backend for TestBackend {
        fn refresh(&self, _scope: SearchScope) -> Result<(), BackendError> {
            Ok(())
        }

        fn search(&self, request: &SearchRequest) -> Result<SearchResponse, BackendError> {
            Ok(SearchResponse {
                scope: request.scope,
                query: request.query.clone(),
                items: Vec::new(),
                status: SearchStatus::Empty(EmptyReason::NoMatches),
            })
        }

        fn activate(&self, id: &ItemId) -> Result<Activation, BackendError> {
            if id.as_str() == "missing" {
                return Err(BackendError::NotFound { item: id.clone() });
            }
            Ok(Activation {
                item: id.clone(),
                outcome: ActivationOutcome::ApplicationLaunched,
            })
        }
    }

    #[test]
    fn parses_documented_request_json() {
        let request: Request =
            serde_json::from_str(r#"{"method":"search","scope":"applications","query":"safari"}"#)
                .unwrap();
        assert_eq!(
            request,
            Request::Search {
                scope: SearchScope::Applications,
                query: "safari".to_string()
            }
        );

        let request: Request =
            serde_json::from_str(r#"{"method":"activate","id":"app:/Applications/Safari.app"}"#)
                .unwrap();
        assert_eq!(
            request,
            Request::Activate {
                id: ItemId::new("app:/Applications/Safari.app")
            }
        );

        let request: Request = serde_json::from_str(r#"{"method":"ping"}"#).unwrap();
        assert_eq!(request, Request::Ping);
    }

    #[test]
    fn encodes_success_and_error_envelopes() {
        let response = handle_request(
            &TestBackend,
            Request::Search {
                scope: SearchScope::Applications,
                query: "sa".to_string(),
            },
        );
        let value = serde_json::to_value(&response).unwrap();
        assert_eq!(value["ok"], json!(true));
        assert_eq!(value["result"]["scope"], json!("applications"));
        assert!(value.get("error").is_none());

        let response = handle_request(&TestBackend, Request::Ping);
        let value = serde_json::to_value(&response).unwrap();
        assert_eq!(value["ok"], json!(true));
        assert_eq!(value["result"]["pong"], json!(true));

        let response = handle_request(
            &TestBackend,
            Request::Activate {
                id: ItemId::new("missing"),
            },
        );
        let value = serde_json::to_value(&response).unwrap();
        assert_eq!(value["ok"], json!(false));
        assert_eq!(
            value["error"],
            json!({"kind": "not_found", "item": "missing"})
        );
        assert!(value.get("result").is_none());
    }

    #[test]
    fn serves_requests_and_bad_json_over_unix_socket_pair() {
        let (server, client) = UnixStream::pair().unwrap();
        let backend: Arc<dyn Backend> = Arc::new(TestBackend);
        let worker = thread::spawn(move || serve_connection(backend, server));

        let mut writer = client.try_clone().unwrap();
        writeln!(
            writer,
            r#"{{"method":"search","scope":"clipboard_history","query":"cargo"}}"#
        )
        .unwrap();
        writer.flush().unwrap();

        let mut reader = BufReader::new(client);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let response: Response = serde_json::from_str(&line).unwrap();
        assert!(response.ok);
        assert_eq!(
            response.result.unwrap()["status"],
            json!({"empty": "no_matches"})
        );

        writeln!(writer, "{{not-json}}").unwrap();
        writer.flush().unwrap();
        line.clear();
        reader.read_line(&mut line).unwrap();
        let response: Response = serde_json::from_str(&line).unwrap();
        assert!(!response.ok);
        match response.error.unwrap() {
            BackendError::Internal { message } => {
                assert!(message.contains("invalid request"), "{message}");
            }
            other => panic!("unexpected error: {other:?}"),
        }

        writeln!(writer, r#"{{"method":"ping"}}"#).unwrap();
        writer.flush().unwrap();
        line.clear();
        reader.read_line(&mut line).unwrap();
        let response: Response = serde_json::from_str(&line).unwrap();
        assert!(response.ok);
        assert_eq!(response.result.unwrap(), json!({"pong": true}));

        drop(writer);
        drop(reader);
        worker.join().unwrap();
    }

    #[test]
    fn binds_private_socket_rejects_second_instance_and_cleans_stale() {
        let (dir, socket) = temp_socket("bind");
        let listener = bind_socket(&socket).unwrap();
        assert_eq!(
            fs::metadata(&socket).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );

        let second = bind_socket(&socket).unwrap_err();
        assert_eq!(second.kind(), ErrorKind::AddrInUse);

        drop(listener);
        // After the listener is closed the socket is dead and must be removed.
        let listener = bind_socket(&socket).unwrap();
        cleanup_socket(&socket);
        assert!(!socket.exists());
        drop(listener);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn rejects_non_socket_path() {
        let (dir, socket) = temp_socket("nonsocket");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&socket, b"file").unwrap();
        let err = bind_socket(&socket).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::AlreadyExists);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn serves_listener_until_shutdown_flag() {
        let (dir, socket) = temp_socket("listener");
        let listener = bind_socket(&socket).unwrap();
        let backend: Arc<dyn Backend> = Arc::new(TestBackend);
        let shutdown = Arc::new(AtomicBool::new(false));
        let worker = {
            let shutdown = Arc::clone(&shutdown);
            thread::spawn(move || serve_listener(listener, backend, shutdown))
        };

        let mut stream = UnixStream::connect(&socket).unwrap();
        writeln!(stream, r#"{{"method":"ping"}}"#).unwrap();
        stream.flush().unwrap();
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let response: Response = serde_json::from_str(&line).unwrap();
        assert!(response.ok);

        shutdown.store(true, Ordering::Relaxed);
        worker.join().unwrap().unwrap();
        cleanup_socket(&socket);
        let _ = fs::remove_dir_all(dir);
    }

    fn temp_socket(name: &str) -> (PathBuf, PathBuf) {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = env::temp_dir().join(format!(
            "trish-backendd-{name}-{}-{nanos}",
            std::process::id()
        ));
        let socket = dir.join("trish.sock");
        (dir, socket)
    }
}
