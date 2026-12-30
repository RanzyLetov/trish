//! Trish daemon for Linux: JSON over a Unix socket on top of the shared core.

use std::error::Error;
use std::os::unix::io::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use trish_api::Backend;
use trish_backend::DefaultBackend;
use trish_backendd::{
    bind_socket, cleanup_socket, resolve_socket_path, serve_listener_with_wakeup,
};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("trish-backendd: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let Some(socket) = parse_args()? else {
        return Ok(());
    };
    let listener = bind_socket(&socket)?;
    let backend: Arc<dyn Backend> =
        Arc::new(DefaultBackend::new(trish_platform_linux::system_ports()));
    let (signal_read, signal_write) = UnixStream::pair()?;
    let _sigterm = signal_hook::low_level::pipe::register(
        signal_hook::consts::SIGTERM,
        signal_write.try_clone()?,
    )?;
    let _sigint =
        signal_hook::low_level::pipe::register(signal_hook::consts::SIGINT, signal_write)?;
    let shutdown = Arc::new(AtomicBool::new(false));

    eprintln!("trish-backendd: listening on {}", socket.display());
    let result = serve_listener_with_wakeup(listener, backend, shutdown, signal_read.as_raw_fd());
    cleanup_socket(&socket);
    result?;
    eprintln!("trish-backendd: stopped");
    Ok(())
}

fn parse_args() -> Result<Option<PathBuf>, Box<dyn Error>> {
    let mut socket = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print_usage();
                return Ok(None);
            }
            "--socket" => {
                let value = args.next().ok_or("--socket requires a path")?;
                socket = Some(PathBuf::from(value));
            }
            other if other.starts_with("--socket=") => {
                socket = Some(PathBuf::from(&other["--socket=".len()..]));
            }
            other => return Err(format!("unknown argument: {other}").into()),
        }
    }
    Ok(Some(resolve_socket_path(socket)?))
}

fn print_usage() {
    println!("Usage: trish-backendd [--socket <path>]");
    println!();
    println!("  --socket <path>  Unix socket path (overrides TRISH_SOCKET)");
    println!("  -h, --help       Show this help");
    println!();
    println!("Default: $XDG_RUNTIME_DIR/trish/trish.sock");
    println!("or $TMPDIR/trish-<uid>/trish.sock when XDG_RUNTIME_DIR is unset.");
}
