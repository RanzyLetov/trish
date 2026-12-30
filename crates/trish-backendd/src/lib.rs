//! Trish daemon JSON-over-Unix-socket server.
//!
//! The library part contains the protocol, connection handling, and socket
//! management; `main.rs` only wires the system ports and handles signals.

use std::env;
use std::fs;
use std::io::{self, BufRead, BufReader, ErrorKind, Write};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::io::{AsRawFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;
use trish_api::{
    Activation, Backend, BackendError, ItemId, SearchRequest, SearchResponse, SearchScope,
};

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

#[derive(Serialize)]
struct PongResult {
    pong: bool,
}

#[derive(Serialize)]
struct RefreshResult {
    scope: SearchScope,
}

enum WireResult {
    Pong,
    Refresh { scope: SearchScope },
    Search(SearchResponse),
    Activation(Activation),
}

impl Serialize for WireResult {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Self::Pong => PongResult { pong: true }.serialize(serializer),
            Self::Refresh { scope } => RefreshResult { scope: *scope }.serialize(serializer),
            Self::Search(response) => response.serialize(serializer),
            Self::Activation(activation) => activation.serialize(serializer),
        }
    }
}

#[derive(Serialize)]
struct SuccessEnvelope<'a, T: Serialize> {
    ok: bool,
    result: &'a T,
}

#[derive(Serialize)]
struct ErrorEnvelope<'a> {
    ok: bool,
    error: &'a BackendError,
}

fn dispatch_request(backend: &dyn Backend, request: Request) -> Result<WireResult, BackendError> {
    match request {
        Request::Ping => Ok(WireResult::Pong),
        Request::Refresh { scope } => {
            backend.refresh(scope)?;
            Ok(WireResult::Refresh { scope })
        }
        Request::Search { scope, query } => {
            let request = SearchRequest { scope, query };
            backend.search(&request).map(WireResult::Search)
        }
        Request::Activate { id } => backend.activate(&id).map(WireResult::Activation),
    }
}

/// Handles a single request against the backend.
pub fn handle_request(backend: &dyn Backend, request: Request) -> Response {
    match dispatch_request(backend, request) {
        Ok(result) => Response::success(result),
        Err(error) => Response::failure(error),
    }
}

fn encode_response(result: Result<WireResult, BackendError>, out: &mut Vec<u8>) -> bool {
    out.clear();
    let encoded = match result {
        Ok(result) => serde_json::to_writer(
            &mut *out,
            &SuccessEnvelope {
                ok: true,
                result: &result,
            },
        ),
        Err(error) => serde_json::to_writer(
            &mut *out,
            &ErrorEnvelope {
                ok: false,
                error: &error,
            },
        ),
    };
    if encoded.is_err() {
        return false;
    }
    out.push(b'\n');
    true
}

/// Serves a single connection: one JSON request per line.
pub fn serve_connection(backend: Arc<dyn Backend>, stream: UnixStream) {
    let Ok(reader_stream) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(reader_stream);
    let mut writer = stream;
    let mut line = String::new();
    let mut out = Vec::with_capacity(256);

    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(_) => break,
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let result = match serde_json::from_str::<Request>(trimmed) {
            Ok(request) => dispatch_request(backend.as_ref(), request),
            Err(err) => Err(BackendError::Internal {
                message: format!("invalid request: {err}"),
            }),
        };
        if !encode_response(result, &mut out) {
            break;
        }
        if writer.write_all(&out).is_err() || writer.flush().is_err() {
            break;
        }
    }
}

/// Accepts connections until `shutdown` becomes `true`.
///
/// Each connection is served on a separate thread. The listening socket is put
/// into non-blocking mode and polled, so an idle daemon does not busy-loop.
pub fn serve_listener(
    listener: UnixListener,
    backend: Arc<dyn Backend>,
    shutdown: Arc<AtomicBool>,
) -> io::Result<()> {
    serve_listener_loop(listener, backend, shutdown, None)
}

/// Like [`serve_listener`], but also stops immediately when `wake_fd` becomes
/// readable (for example, a signal self-pipe), without any polling timeout.
pub fn serve_listener_with_wakeup(
    listener: UnixListener,
    backend: Arc<dyn Backend>,
    shutdown: Arc<AtomicBool>,
    wake_fd: RawFd,
) -> io::Result<()> {
    serve_listener_loop(listener, backend, shutdown, Some(wake_fd))
}

fn serve_listener_loop(
    listener: UnixListener,
    backend: Arc<dyn Backend>,
    shutdown: Arc<AtomicBool>,
    wake_fd: Option<RawFd>,
) -> io::Result<()> {
    listener.set_nonblocking(true)?;
    let listener_fd = listener.as_raw_fd();
    while !shutdown.load(Ordering::Relaxed) {
        let mut fds = [
            libc::pollfd {
                fd: listener_fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: wake_fd.unwrap_or(-1),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let nfds = if wake_fd.is_some() { 2 } else { 1 };
        let timeout = if wake_fd.is_some() { -1 } else { 100 };
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), nfds, timeout) };
        if ready < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        if ready == 0 {
            continue;
        }
        if wake_fd.is_some() && fds[1].revents != 0 {
            shutdown.store(true, Ordering::Relaxed);
            break;
        }
        if fds[0].revents == 0 {
            continue;
        }
        match listener.accept() {
            Ok((stream, _)) => {
                if let Err(err) = stream.set_nonblocking(false) {
                    eprintln!("trish-backendd: failed to configure connection: {err}");
                    continue;
                }
                let backend = Arc::clone(&backend);
                let spawned = thread::Builder::new()
                    .stack_size(256 * 1024)
                    .spawn(move || serve_connection(backend, stream));
                if let Err(err) = spawned {
                    eprintln!("trish-backendd: failed to spawn connection thread: {err}");
                }
            }
            Err(err) if err.kind() == ErrorKind::WouldBlock => {}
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
    use serde_json::json;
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
