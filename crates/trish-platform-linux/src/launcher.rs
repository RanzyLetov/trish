//! Background application launching.

use std::process::{Command, Stdio};
use std::thread;

use trish_backend::system::{AppLauncher, AppRecord, SystemError};

/// Launches an application from `AppRecord::command` as a separate process.
#[derive(Debug, Clone, Copy, Default)]
pub struct LinuxAppLauncher;

impl AppLauncher for LinuxAppLauncher {
    fn launch(&self, app: &AppRecord) -> Result<(), SystemError> {
        let (program, args) = app
            .command
            .split_first()
            .ok_or_else(|| SystemError::new(format!("empty command for \"{}\"", app.name)))?;
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| {
                SystemError::new(format!(
                    "failed to launch \"{}\" ({program}): {err}",
                    app.name
                ))
            })?;
        // Reap the child on a separate thread so the daemon does not accumulate
        // zombies.
        thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }
}
