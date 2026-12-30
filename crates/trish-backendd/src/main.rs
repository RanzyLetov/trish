//! Trish daemon for Linux: JSON over a Unix socket on top of the shared core.

use std::error::Error;
use std::os::unix::io::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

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
    signal_write.set_nonblocking(true)?;
    install_signal_handlers(signal_write.as_raw_fd())?;
    let shutdown = Arc::new(AtomicBool::new(false));

    eprintln!("trish-backendd: listening on {}", socket.display());
    let result = serve_listener_with_wakeup(listener, backend, shutdown, signal_read.as_raw_fd());
    SIGNAL_FD.store(-1, Ordering::Relaxed);
    drop(signal_write);
    cleanup_socket(&socket);
    result?;
    eprintln!("trish-backendd: stopped");
    Ok(())
}

static SIGNAL_FD: AtomicI32 = AtomicI32::new(-1);

extern "C" fn handle_signal(_signal: libc::c_int) {
    let fd = SIGNAL_FD.load(Ordering::Relaxed);
    if fd >= 0 {
        let byte = 1u8;
        // `write` is async-signal-safe; the read end stays open until shutdown.
        unsafe {
            libc::write(fd, (&byte as *const u8).cast(), 1);
        }
    }
}

fn install_signal_handlers(wake_fd: std::os::unix::io::RawFd) -> std::io::Result<()> {
    SIGNAL_FD.store(wake_fd, Ordering::Relaxed);
    for signal in [libc::SIGTERM, libc::SIGINT] {
        let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
        action.sa_sigaction = handle_signal as *const () as usize;
        unsafe {
            libc::sigemptyset(&mut action.sa_mask);
        }
        action.sa_flags = 0;
        if unsafe { libc::sigaction(signal, &action, std::ptr::null_mut()) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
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
