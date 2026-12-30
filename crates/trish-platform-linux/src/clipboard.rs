//! Clipboard history through `stash` and writes back through `wl-copy`.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use trish_api::ClipboardKind;
use trish_backend::system::{Clipboard, ClipboardContent, ClipboardRecord, SystemError};

/// Wayland clipboard adapter: reads history from `stash` and writes through
/// `wl-copy`.
#[derive(Debug, Clone)]
pub struct StashClipboard {
    stash_bin: PathBuf,
    wl_copy_bin: PathBuf,
    image_cache: Arc<Mutex<HashMap<String, PathBuf>>>,
}

impl Default for StashClipboard {
    fn default() -> Self {
        Self::new("stash", "wl-copy")
    }
}

impl StashClipboard {
    /// Creates an adapter with the given paths to `stash` and `wl-copy`.
    pub fn new(stash_bin: impl Into<PathBuf>, wl_copy_bin: impl Into<PathBuf>) -> Self {
        Self {
            stash_bin: stash_bin.into(),
            wl_copy_bin: wl_copy_bin.into(),
            image_cache: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn cached_image(&self, id: &str) -> Option<PathBuf> {
        let mut cache = self
            .image_cache
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let path = cache.get(id)?.clone();
        if path.is_file() {
            Some(path)
        } else {
            cache.remove(id);
            None
        }
    }

    fn store_image(&self, id: &str, path: &Path) {
        let mut cache = self
            .image_cache
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if cache.len() >= 1024 {
            cache.clear();
        }
        cache.insert(id.to_string(), path.to_path_buf());
    }

    fn run_stash(&self, args: &[&str]) -> Result<String, SystemError> {
        let output = Command::new(&self.stash_bin)
            .args(args)
            .output()
            .map_err(|err| {
                SystemError::new(format!("failed to run {}: {err}", self.stash_bin.display()))
            })?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let message = stderr.trim();
            return Err(SystemError::new(format!(
                "{} exited with an error ({}): {}",
                self.stash_bin.display(),
                output.status,
                if message.is_empty() {
                    "no details"
                } else {
                    message
                }
            )));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn resolve_image_path(&self, id: &str) -> Result<Option<PathBuf>, SystemError> {
        if let Some(path) = self.cached_image(id) {
            return Ok(Some(path));
        }
        let output = self.run_stash(&["--get-id", id])?;
        let Some(content) = parse_entry_output(&output, id) else {
            return Ok(None);
        };
        let line = content.lines().next().unwrap_or("").trim_end_matches('\r');
        if line.is_empty() {
            return Ok(None);
        }
        let path = PathBuf::from(line);
        if path.is_file() {
            self.store_image(id, &path);
            Ok(Some(path))
        } else {
            Ok(None)
        }
    }

    fn write_stdin(&self, args: &[&str], input: &[u8]) -> Result<(), SystemError> {
        // wl-copy forks a background process to own the clipboard. Do not keep
        // stderr on a pipe, otherwise the child may prevent seeing EOF after
        // the parent exits.
        let mut child = self.spawn_wl_copy(args)?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(input);
        }
        self.wait_wl_copy(child)
    }

    fn write_file_stdin(&self, args: &[&str], path: &Path) -> Result<(), SystemError> {
        let mut file = fs::File::open(path).map_err(|err| {
            SystemError::new(format!("failed to open image {}: {err}", path.display()))
        })?;
        let mut child = self.spawn_wl_copy(args)?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = io::copy(&mut file, &mut stdin);
        }
        self.wait_wl_copy(child)
    }

    fn spawn_wl_copy(&self, args: &[&str]) -> Result<std::process::Child, SystemError> {
        Command::new(&self.wl_copy_bin)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| {
                SystemError::new(format!(
                    "failed to run {}: {err}",
                    self.wl_copy_bin.display()
                ))
            })
    }

    fn wait_wl_copy(&self, mut child: std::process::Child) -> Result<(), SystemError> {
        let status = child.wait().map_err(|err| {
            SystemError::new(format!(
                "failed to wait for {}: {err}",
                self.wl_copy_bin.display()
            ))
        })?;
        if !status.success() {
            return Err(SystemError::new(format!(
                "{} exited with an error ({status})",
                self.wl_copy_bin.display()
            )));
        }
        Ok(())
    }
}

impl Clipboard for StashClipboard {
    fn list(&self, kind: ClipboardKind) -> Result<Vec<ClipboardRecord>, SystemError> {
        let (kind_arg, is_textual) = match kind {
            ClipboardKind::Text => ("text", true),
            ClipboardKind::Files => ("files", true),
            ClipboardKind::Images => ("images", false),
        };
        let output = self.run_stash(&["--list", "--kind", kind_arg])?;
        let mut records = parse_list_output(&output, kind);
        if is_textual {
            return Ok(records);
        }
        let mut pending = Vec::new();
        for (index, record) in records.iter_mut().enumerate() {
            let preview_path = Path::new(&record.preview);
            if preview_path.is_file() {
                record.image = Some(preview_path.to_path_buf());
                continue;
            }
            if record.preview.contains('…') || record.preview.ends_with("...") {
                if let Some(path) = self.cached_image(&record.id) {
                    record.image = Some(path);
                } else {
                    pending.push(index);
                }
            }
        }
        if pending.len() == 1 {
            let index = pending[0];
            if let Ok(Some(path)) = self.resolve_image_path(&records[index].id) {
                records[index].image = Some(path);
            }
        } else if !pending.is_empty() {
            let next = AtomicUsize::new(0);
            let workers = pending.len().min(4);
            let resolved: Vec<Vec<(usize, PathBuf)>> = std::thread::scope(|scope| {
                let handles: Vec<_> = (0..workers)
                    .map(|_| {
                        let next = &next;
                        let pending = &pending;
                        let records = &records;
                        scope.spawn(move || {
                            let mut found = Vec::new();
                            loop {
                                let position = next.fetch_add(1, Ordering::Relaxed);
                                let Some(&index) = pending.get(position) else {
                                    break;
                                };
                                if let Ok(Some(path)) = self.resolve_image_path(&records[index].id)
                                {
                                    found.push((index, path));
                                }
                            }
                            found
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .map(|handle| handle.join().unwrap_or_default())
                    .collect()
            });
            for (index, path) in resolved.into_iter().flatten() {
                records[index].image = Some(path);
            }
        }
        Ok(records)
    }

    fn content(
        &self,
        id: &str,
        kind: ClipboardKind,
    ) -> Result<Option<ClipboardContent>, SystemError> {
        if id.is_empty() || !id.chars().all(|ch| ch.is_ascii_digit()) {
            return Ok(None);
        }
        let output = self.run_stash(&["--get-id", id])?;
        let Some(content) = parse_entry_output(&output, id) else {
            return Ok(None);
        };
        match kind {
            ClipboardKind::Text => Ok(Some(ClipboardContent::Text(content.to_string()))),
            ClipboardKind::Files => {
                let paths: Vec<PathBuf> = content
                    .lines()
                    .map(|line| line.trim_end_matches('\r'))
                    .filter(|line| !line.is_empty())
                    .map(PathBuf::from)
                    .collect();
                Ok(Some(ClipboardContent::Files(paths)))
            }
            ClipboardKind::Images => {
                let line = content.lines().next().unwrap_or("").trim();
                if line.is_empty() {
                    return Ok(None);
                }
                let path = PathBuf::from(line);
                if !path.is_file() {
                    return Ok(None);
                }
                Ok(Some(ClipboardContent::Files(vec![path])))
            }
        }
    }

    fn write(&self, content: &ClipboardContent) -> Result<(), SystemError> {
        match content {
            ClipboardContent::Text(text) => self.write_stdin(&[], text.as_bytes()),
            ClipboardContent::Files(paths) => {
                if paths.is_empty() {
                    return Err(SystemError::new("empty file list for the clipboard"));
                }
                if paths.len() == 1
                    && let Some(mime) = image_mime(&paths[0])
                {
                    return self.write_file_stdin(&["--type", mime], &paths[0]);
                }
                let mut uri_list = String::new();
                for path in paths {
                    let absolute = if path.is_absolute() {
                        path.clone()
                    } else {
                        std::env::current_dir()
                            .map_err(|err| {
                                SystemError::new(format!(
                                    "failed to get the current directory: {err}"
                                ))
                            })?
                            .join(path)
                    };
                    let encoded = percent_encode_path(&absolute.to_string_lossy());
                    uri_list.push_str("file://");
                    uri_list.push_str(&encoded);
                    uri_list.push_str("\r\n");
                }
                self.write_stdin(&["--type", "text/uri-list"], uri_list.as_bytes())
            }
        }
    }
}

fn parse_list_output(output: &str, kind: ClipboardKind) -> Vec<ClipboardRecord> {
    let mut records = Vec::new();
    for line in output.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        let Some((id, preview)) = line.split_once('\t') else {
            continue;
        };
        if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_digit()) {
            continue;
        }
        records.push(ClipboardRecord {
            id: id.to_string(),
            kind,
            preview: preview.to_string(),
            image: None,
        });
    }
    records
}

fn parse_entry_output<'a>(output: &'a str, id: &str) -> Option<&'a str> {
    let line = output.strip_suffix('\n').unwrap_or(output);
    line.strip_prefix(id)?.strip_prefix("::")
}

fn image_mime(path: &Path) -> Option<&'static str> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    match extension.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "bmp" => Some("image/bmp"),
        "gif" => Some("image/gif"),
        _ => None,
    }
}

fn percent_encode_path(path: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(path.len() + 8);
    for &byte in path.as_bytes() {
        let keep = byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.' | b'~');
        if keep {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn temp_dir(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "trish-clipboard-{name}-{}-{nanos}",
            std::process::id()
        ))
    }

    #[test]
    fn parses_stash_list_and_entry_outputs() {
        let records = parse_list_output(
            "115\tgit@github.com:RanzyLetov/trish.git\n114\tsecond entry\nbad\tline\n",
            ClipboardKind::Text,
        );
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].id, "115");
        assert_eq!(records[0].preview, "git@github.com:RanzyLetov/trish.git");
        assert_eq!(records[1].id, "114");

        assert_eq!(parse_entry_output("7::hello\n", "7"), Some("hello"));
        assert_eq!(parse_entry_output("7::\n", "7"), Some(""));
        assert_eq!(parse_entry_output("Entry id=7 not found\n", "7"), None);
    }

    #[test]
    fn reads_history_from_stash_binary() {
        let base = temp_dir("stash");
        fs::create_dir_all(&base).unwrap();
        let script = base.join("stash");
        fs::write(
            &script,
            "#!/bin/sh\ncase \"$1\" in\n  --list) printf '7\\tfirst\\n5\\tsecond\\n' ;;\n  --get-id) if [ \"$2\" = 7 ]; then printf '7::hello\\n'; fi ;;\n  *) exit 2 ;;\nesac\n",
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

        let clipboard = StashClipboard::new(&script, "/bin/true");
        let records = clipboard.list(ClipboardKind::Text).unwrap();
        assert_eq!(
            records
                .iter()
                .map(|record| (record.id.as_str(), record.preview.as_str()))
                .collect::<Vec<_>>(),
            vec![("7", "first"), ("5", "second")]
        );
        assert_eq!(
            clipboard.content("7", ClipboardKind::Text).unwrap(),
            Some(ClipboardContent::Text("hello".to_string()))
        );
        assert_eq!(clipboard.content("99", ClipboardKind::Text).unwrap(), None);
        assert_eq!(
            clipboard.content("../bad", ClipboardKind::Text).unwrap(),
            None
        );

        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn caches_resolved_image_paths_between_listings() {
        let base = temp_dir("image-cache");
        fs::create_dir_all(&base).unwrap();
        let image = base.join("demo.png");
        fs::write(&image, b"png").unwrap();
        let counter = base.join("calls");
        let script = base.join("stash");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\ncase \"$1\" in\n  --list) printf '7\\t%s...\\n' \"$2\" ;;\n  --get-id) echo x >> '{}'; printf '7::%s\\n' '{}' ;;\n  *) exit 2 ;;\nesac\n",
                counter.display(),
                image.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

        let clipboard = StashClipboard::new(&script, "/bin/true");
        for _ in 0..2 {
            let records = clipboard.list(ClipboardKind::Images).unwrap();
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].image.as_deref(), Some(image.as_path()));
        }
        assert_eq!(fs::read_to_string(&counter).unwrap().lines().count(), 1);

        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn encodes_file_uris_and_detects_image_mime() {
        assert_eq!(
            percent_encode_path("/tmp/my file#1.png"),
            "/tmp/my%20file%231.png"
        );
        assert_eq!(image_mime(Path::new("/tmp/a.png")), Some("image/png"));
        assert_eq!(image_mime(Path::new("/tmp/a.txt")), None);
    }
}
