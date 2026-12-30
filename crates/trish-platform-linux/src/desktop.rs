//! Application catalog from `.desktop` files.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use trish_backend::system::{AppCatalog, AppRecord, SystemError};

use crate::paths::{data_dirs, data_home, home_dir, push_unique};

/// Application directories scanned by default.
pub fn default_app_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = data_home() {
        push_unique(&mut dirs, home.join("applications"));
    }
    for data in data_dirs() {
        push_unique(&mut dirs, data.join("applications"));
    }
    if let Some(home) = home_dir() {
        push_unique(
            &mut dirs,
            home.join(".local/share/flatpak/exports/share/applications"),
        );
    }
    push_unique(
        &mut dirs,
        PathBuf::from("/var/lib/flatpak/exports/share/applications"),
    );
    dirs
}

/// Application catalog that reads `.desktop` files from the given directories.
#[derive(Debug, Clone, Default)]
pub struct LinuxAppCatalog {
    dirs: Vec<PathBuf>,
}

impl LinuxAppCatalog {
    /// Creates a catalog over the given directories in priority order.
    pub fn new(dirs: Vec<PathBuf>) -> Self {
        Self { dirs }
    }
}

impl AppCatalog for LinuxAppCatalog {
    fn list_apps(&self) -> Result<Vec<AppRecord>, SystemError> {
        let dirs = if self.dirs.is_empty() {
            default_app_dirs()
        } else {
            self.dirs.clone()
        };
        let mut seen = HashSet::new();
        let mut apps = Vec::new();
        let mut ctx = ScanContext::new();
        for dir in &dirs {
            scan_dir(dir, dir, 0, &mut seen, &mut apps, &mut ctx);
        }
        // Two stable sorts avoid allocating lowercase keys on every comparison.
        apps.sort_by(|a, b| a.id.cmp(&b.id));
        apps.sort_by_cached_key(|app| app.name.to_lowercase());
        Ok(apps)
    }
}

fn scan_dir(
    root: &Path,
    dir: &Path,
    depth: usize,
    seen: &mut HashSet<String>,
    out: &mut Vec<AppRecord>,
    ctx: &mut ScanContext,
) {
    if depth > 6 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let (is_dir, is_file) = if file_type.is_symlink() {
            match fs::metadata(&path) {
                Ok(metadata) => (metadata.is_dir(), metadata.is_file()),
                Err(_) => continue,
            }
        } else {
            (file_type.is_dir(), file_type.is_file())
        };
        if is_dir {
            scan_dir(root, &path, depth + 1, seen, out, ctx);
            continue;
        }
        if !is_file || path.extension().and_then(|ext| ext.to_str()) != Some("desktop") {
            continue;
        }
        let Some(relative) = path.strip_prefix(root).ok() else {
            continue;
        };
        let Some(desktop_id) = desktop_id(relative) else {
            continue;
        };
        if !seen.insert(desktop_id.clone()) {
            continue;
        }
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        let content = String::from_utf8_lossy(&bytes);
        if let Some(record) = app_record_from_desktop_with(&desktop_id, &content, ctx) {
            out.push(record);
        }
    }
}

fn desktop_id(relative: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for component in relative.components() {
        let part = component.as_os_str().to_str()?;
        if part.is_empty() {
            continue;
        }
        parts.push(part);
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("-"))
}

#[cfg(test)]
fn app_record_from_desktop(desktop_id: &str, content: &str) -> Option<AppRecord> {
    let mut ctx = ScanContext::new();
    app_record_from_desktop_with(desktop_id, content, &mut ctx)
}

fn app_record_from_desktop_with(
    desktop_id: &str,
    content: &str,
    ctx: &mut ScanContext,
) -> Option<AppRecord> {
    let entry = parse_entry(content)?;
    if entry.kind.as_deref() != Some("Application") || entry.hidden || entry.no_display {
        return None;
    }
    let name = entry.name.filter(|value| !value.is_empty())?.into_owned();
    let exec = entry.exec.filter(|value| !value.is_empty())?;
    if let Some(try_exec) = entry.try_exec.as_deref().filter(|value| !value.is_empty())
        && !ctx.executable_in_path(try_exec)
    {
        return None;
    }
    let mut command = parse_exec(exec.as_ref());
    if command.is_empty() {
        return None;
    }
    let subtitle = command
        .first()
        .and_then(|arg| Path::new(arg).file_name())
        .and_then(|name| name.to_str())
        .map(str::to_string)
        .or_else(|| {
            desktop_id
                .strip_suffix(".desktop")
                .map(str::to_string)
                .filter(|value| !value.is_empty())
        });

    if entry.terminal
        && let Some(mut prefix) = ctx.find_terminal()
    {
        prefix.append(&mut command);
        command = prefix;
    }
    if let Some(path) = entry.path.as_deref().filter(|value| !value.is_empty())
        && Path::new(path).is_dir()
    {
        let original = command;
        command = vec![
            "sh".to_string(),
            "-c".to_string(),
            "cd -- \"$1\" || exit 1; shift; exec \"$@\"".to_string(),
            "sh".to_string(),
            path.to_string(),
        ];
        command.extend(original);
    }

    let icon = entry
        .icon
        .filter(|value| !value.is_empty())
        .map(Cow::into_owned);
    let icon_fallback = desktop_id
        .strip_suffix(".desktop")
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .filter(|value| Some(value.as_str()) != icon.as_deref());

    Some(AppRecord {
        id: desktop_id.to_string(),
        name,
        subtitle,
        command,
        icon,
        icon_fallback,
    })
}

#[derive(Debug, Default)]
struct DesktopEntry<'a> {
    kind: Option<Cow<'a, str>>,
    name: Option<Cow<'a, str>>,
    exec: Option<Cow<'a, str>>,
    icon: Option<Cow<'a, str>>,
    hidden: bool,
    no_display: bool,
    terminal: bool,
    try_exec: Option<Cow<'a, str>>,
    path: Option<Cow<'a, str>>,
}

fn parse_entry(content: &str) -> Option<DesktopEntry<'_>> {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let mut entry = DesktopEntry::default();
    let mut in_desktop_group = false;
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_desktop_group = line == "[Desktop Entry]";
            continue;
        }
        if !in_desktop_group {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.contains('[') {
            continue;
        }
        let raw_value = value.trim();
        match key {
            "Type" => entry.kind = Some(unescape_value(raw_value)),
            "Name" => entry.name = Some(unescape_value(raw_value)),
            "Exec" => entry.exec = Some(unescape_value(raw_value)),
            "Icon" => entry.icon = Some(unescape_value(raw_value)),
            "Hidden" => entry.hidden = raw_value.eq_ignore_ascii_case("true"),
            "NoDisplay" => entry.no_display = raw_value.eq_ignore_ascii_case("true"),
            "Terminal" => entry.terminal = raw_value.eq_ignore_ascii_case("true"),
            "TryExec" => entry.try_exec = Some(unescape_value(raw_value)),
            "Path" => entry.path = Some(unescape_value(raw_value)),
            _ => {}
        }
    }
    entry.kind.as_ref()?;
    Some(entry)
}

fn unescape_value(value: &str) -> Cow<'_, str> {
    if !value.as_bytes().contains(&b'\\') {
        return Cow::Borrowed(value);
    }
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    Cow::Owned(out)
}

/// Parses the `Exec` field per the Desktop Entry rules: quoting, escaping, and
/// field code removal (`%f`, `%U`, etc.).
fn parse_exec(exec: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut in_quotes = false;
    let mut chars = exec.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '"' {
            in_quotes = !in_quotes;
            in_token = true;
            continue;
        }
        if ch == '\\' {
            if let Some(next) = chars.next() {
                current.push(next);
                in_token = true;
            }
            continue;
        }
        if ch == '%' {
            match chars.peek().copied() {
                Some('%') => {
                    chars.next();
                    current.push('%');
                    in_token = true;
                }
                Some(_) => {
                    chars.next();
                }
                None => {
                    current.push('%');
                    in_token = true;
                }
            }
            continue;
        }
        if !in_quotes && ch.is_whitespace() {
            if in_token {
                args.push(std::mem::take(&mut current));
                in_token = false;
            }
            continue;
        }
        current.push(ch);
        in_token = true;
    }
    if in_token {
        args.push(current);
    }
    args
}

struct ScanContext {
    path_dirs: Vec<PathBuf>,
    executable_cache: HashMap<String, bool>,
    terminal: Option<Option<Vec<String>>>,
}

impl ScanContext {
    fn new() -> Self {
        let path_dirs = std::env::var_os("PATH")
            .map(|paths| std::env::split_paths(&paths).collect())
            .unwrap_or_default();
        Self {
            path_dirs,
            executable_cache: HashMap::new(),
            terminal: None,
        }
    }

    fn executable_in_path(&mut self, command: &str) -> bool {
        let path = Path::new(command);
        if path.is_absolute() || command.contains('/') {
            return is_executable(path);
        }
        if let Some(&cached) = self.executable_cache.get(command) {
            return cached;
        }
        let found = self
            .path_dirs
            .iter()
            .any(|dir| is_executable(&dir.join(command)));
        self.executable_cache.insert(command.to_string(), found);
        found
    }

    fn find_terminal(&mut self) -> Option<Vec<String>> {
        if let Some(cached) = &self.terminal {
            return cached.clone();
        }
        let terminal = self.detect_terminal();
        self.terminal = Some(terminal.clone());
        terminal
    }

    fn detect_terminal(&mut self) -> Option<Vec<String>> {
        if let Some(value) = std::env::var_os("TERMINAL").filter(|value| !value.is_empty()) {
            let text = value.to_string_lossy();
            let mut command = parse_exec(&text);
            if !command.is_empty() {
                command.push("-e".to_string());
                return Some(command);
            }
        }
        const TERMINALS: &[(&str, &[&str])] = &[
            ("xdg-terminal-exec", &[]),
            ("x-terminal-emulator", &["-e"]),
            ("foot", &["-e"]),
            ("alacritty", &["-e"]),
            ("kitty", &[]),
            ("konsole", &["-e"]),
            ("gnome-terminal", &["--"]),
            ("wezterm", &["start", "--"]),
            ("xterm", &["-e"]),
        ];
        for (program, args) in TERMINALS {
            if self.executable_in_path(program) {
                let mut command = vec![(*program).to_string()];
                command.extend(args.iter().map(|arg| (*arg).to_string()));
                return Some(command);
            }
        }
        None
    }
}

fn is_executable(path: &Path) -> bool {
    fs::metadata(path)
        .map(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_desktop_entry_and_exec_field_codes() {
        let desktop = r#"
[Desktop Entry]
Type=Application
Name=Demo App
Name[de]=Demo Anwendung
Comment=ignored
Exec=demo --flag %f "quoted arg" %%done
Icon=demo-icon
Terminal=false
Categories=Utility;

[Desktop Action Another]
Name=Another
Exec=another
"#;
        let record = app_record_from_desktop("demo.desktop", desktop).unwrap();
        assert_eq!(record.id, "demo.desktop");
        assert_eq!(record.name, "Demo App");
        assert_eq!(
            record.command,
            vec!["demo", "--flag", "quoted arg", "%done"]
        );
        assert_eq!(record.icon.as_deref(), Some("demo-icon"));
        assert_eq!(record.icon_fallback.as_deref(), Some("demo"));
        assert_eq!(record.subtitle.as_deref(), Some("demo"));
    }

    #[test]
    fn skips_hidden_nodisplay_and_non_application_entries() {
        let base = "[Desktop Entry]\nType=Application\nName=Demo\nExec=demo\n";
        assert!(app_record_from_desktop("demo.desktop", base).is_some());
        assert!(app_record_from_desktop("demo.desktop", &format!("{base}Hidden=true\n")).is_none());
        assert!(
            app_record_from_desktop("demo.desktop", &format!("{base}NoDisplay=true\n")).is_none()
        );
        assert!(
            app_record_from_desktop(
                "demo.desktop",
                "[Desktop Entry]\nType=Link\nName=Demo\nExec=demo\n"
            )
            .is_none()
        );
    }

    #[test]
    fn parses_quoted_exec_and_unescapes_values() {
        assert_eq!(
            parse_exec(r#""/opt/My App/bin/tool" --title "Hello \"world\"""#),
            vec!["/opt/My App/bin/tool", "--title", "Hello \"world\""]
        );
        assert_eq!(
            unescape_value(r"Line\sone\nTwo\\three").as_ref(),
            "Line one\nTwo\\three"
        );
    }

    #[test]
    fn scans_directories_recursively_with_xdg_ids_and_precedence() {
        let base = temp_dir("catalog");
        let system = base.join("system");
        let user = base.join("user");
        fs::create_dir_all(system.join("nested")).unwrap();
        fs::create_dir_all(&user).unwrap();
        let nested_file = system.join("nested/other.desktop");
        let system_file = system.join("demo.desktop");
        let user_file = user.join("demo.desktop");
        fs::write(
            &nested_file,
            "[Desktop Entry]\nType=Application\nName=Nested App\nExec=nested-app\n",
        )
        .unwrap();
        fs::write(
            &system_file,
            "[Desktop Entry]\nType=Application\nName=System Demo\nExec=system-demo\n",
        )
        .unwrap();
        fs::write(
            &user_file,
            "[Desktop Entry]\nType=Application\nName=User Demo\nExec=user-demo\n",
        )
        .unwrap();

        let catalog = LinuxAppCatalog::new(vec![user.clone(), system.clone()]);
        let apps = catalog.list_apps().unwrap();
        let demo: Vec<_> = apps.iter().filter(|app| app.id == "demo.desktop").collect();
        assert_eq!(demo.len(), 1);
        assert_eq!(demo[0].name, "User Demo");

        let nested = apps.iter().find(|app| app.id == "nested-other.desktop");
        assert!(nested.is_some());

        let _ = fs::remove_dir_all(base);
    }

    fn temp_dir(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "trish-platform-{name}-{}-{nanos}",
            std::process::id()
        ))
    }
}
