//! Icon file lookup in freedesktop.org directories.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use trish_backend::system::{AppRecord, IconResolver};

use crate::paths::{data_dirs, data_home, home_dir, push_unique};

/// Icon theme directories scanned by default.
pub fn default_icon_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(home) = data_home() {
        push_unique(&mut roots, home.join("icons"));
    }
    for data in data_dirs() {
        push_unique(&mut roots, data.join("icons"));
    }
    if let Some(home) = home_dir() {
        push_unique(&mut roots, home.join(".icons"));
        push_unique(
            &mut roots,
            home.join(".local/share/flatpak/exports/share/icons"),
        );
    }
    push_unique(
        &mut roots,
        PathBuf::from("/var/lib/flatpak/exports/share/icons"),
    );
    roots
}

/// Directories with themed raster icons (`hicolor`-compatible fallback).
pub fn default_pixmap_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = data_home() {
        push_unique(&mut dirs, home.join("pixmaps"));
    }
    for data in data_dirs() {
        push_unique(&mut dirs, data.join("pixmaps"));
    }
    dirs
}

type IconIndex = HashMap<String, (Score, PathBuf)>;

/// Looks up an icon by name in freedesktop themes and `pixmaps`.
pub struct LinuxIconResolver {
    icon_roots: Vec<PathBuf>,
    pixmap_dirs: Vec<PathBuf>,
    index: Mutex<Option<Arc<IconIndex>>>,
}

impl Default for LinuxIconResolver {
    fn default() -> Self {
        Self::new(default_icon_roots(), default_pixmap_dirs())
    }
}

impl LinuxIconResolver {
    /// Creates a resolver over the given icon and pixmap directories.
    pub fn new(icon_roots: Vec<PathBuf>, pixmap_dirs: Vec<PathBuf>) -> Self {
        Self {
            icon_roots,
            pixmap_dirs,
            index: Mutex::new(None),
        }
    }

    fn index(&self) -> Arc<IconIndex> {
        let mut guard = self.index.lock().unwrap_or_else(|err| err.into_inner());
        if let Some(index) = guard.as_ref() {
            return Arc::clone(index);
        }
        let built = Arc::new(build_index(&self.icon_roots, &self.pixmap_dirs));
        *guard = Some(Arc::clone(&built));
        built
    }

    fn lookup(&self, name: &str) -> Option<PathBuf> {
        let key = strip_image_extension(name);
        if key.is_empty() {
            return None;
        }
        self.index().get(key).map(|(_, path)| path.clone())
    }
}

impl IconResolver for LinuxIconResolver {
    fn resolve(&self, app: &AppRecord) -> Option<PathBuf> {
        for candidate in [app.icon.as_deref(), app.icon_fallback.as_deref()]
            .into_iter()
            .flatten()
        {
            if candidate.is_empty() {
                continue;
            }
            let path = Path::new(candidate);
            if path.is_absolute() {
                if path.is_file() {
                    return Some(path.to_path_buf());
                }
                continue;
            }
            if candidate.contains('/') {
                let path = PathBuf::from(candidate);
                if path.is_file() {
                    return Some(path);
                }
                continue;
            }
            if let Some(path) = self.lookup(candidate) {
                return Some(path);
            }
        }
        None
    }
}

fn strip_image_extension(name: &str) -> &str {
    for extension in [".png", ".svg", ".xpm"] {
        if let Some(stripped) = name.strip_suffix(extension) {
            return stripped;
        }
    }
    name
}

type Score = (u8, u8, u8, u8, usize);

fn build_index(icon_roots: &[PathBuf], pixmap_dirs: &[PathBuf]) -> IconIndex {
    let mut best: HashMap<String, (Score, PathBuf)> = HashMap::new();
    for (root_index, root) in icon_roots.iter().enumerate() {
        walk_dir(root, root, 0, root_index, false, &mut best);
    }
    for (root_index, dir) in pixmap_dirs.iter().enumerate() {
        walk_dir(dir, dir, 0, root_index, true, &mut best);
    }
    best
}

fn walk_dir(
    root: &Path,
    dir: &Path,
    depth: usize,
    root_index: usize,
    pixmap: bool,
    best: &mut IconIndex,
) {
    if depth > 8 {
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
            if depth < 8 {
                walk_dir(root, &path, depth + 1, root_index, pixmap, best);
            }
            continue;
        }
        if !is_file {
            continue;
        }
        let Some(extension) = path.extension().and_then(|ext| ext.to_str()) else {
            continue;
        };
        let extension_rank = if extension.eq_ignore_ascii_case("png") {
            0
        } else if extension.eq_ignore_ascii_case("svg") {
            1
        } else if extension.eq_ignore_ascii_case("xpm") {
            2
        } else {
            continue;
        };
        let Some(name) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let relative = path.strip_prefix(root).unwrap_or(&path);
        let score = if pixmap {
            (2, 0, 0, extension_rank, root_index)
        } else {
            let mut context_rank = 1;
            let mut symbolic_rank = 0;
            let mut size = 10;
            for component in relative.components() {
                let Some(component) = component.as_os_str().to_str() else {
                    continue;
                };
                if component == "apps" || component == "applications" {
                    context_rank = 0;
                }
                if component.contains("symbolic") {
                    symbolic_rank = 1;
                }
                if let Some(rank) = size_rank(component)
                    && rank < size
                {
                    size = rank;
                }
            }
            (
                context_rank,
                symbolic_rank,
                size,
                extension_rank,
                root_index,
            )
        };
        let replace = match best.get(name) {
            None => true,
            Some((current, current_path)) => {
                if score != *current {
                    score < *current
                } else {
                    let candidate_relative = relative.to_string_lossy();
                    let current_relative = current_path
                        .strip_prefix(root)
                        .unwrap_or(current_path)
                        .to_string_lossy();
                    candidate_relative < current_relative
                }
            }
        };
        if replace {
            if let Some(existing) = best.get_mut(name) {
                *existing = (score, path);
            } else {
                best.insert(name.to_string(), (score, path));
            }
        }
    }
}

fn size_rank(component: &str) -> Option<u8> {
    if component == "scalable" {
        return Some(2);
    }
    let base = component.split('@').next().unwrap_or(component);
    let mut parts = base.split('x');
    let width = parts.next()?.parse::<u32>().ok()?;
    let height = parts.next()?.parse::<u32>().ok()?;
    if parts.next().is_some() || width == 0 || height == 0 {
        return None;
    }
    let size = width.max(height);
    Some(match size {
        64 => 0,
        48 => 1,
        128 => 3,
        256 => 4,
        32 => 5,
        512 => 6,
        24 => 7,
        16 => 8,
        96 => 9,
        _ => 10,
    })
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
        std::env::temp_dir().join(format!("trish-icons-{name}-{}-{nanos}", std::process::id()))
    }

    fn app(icon: Option<&str>, fallback: Option<&str>) -> AppRecord {
        AppRecord {
            id: "demo.desktop".to_string(),
            name: "Demo".to_string(),
            subtitle: None,
            command: vec!["demo".to_string()],
            icon: icon.map(str::to_string),
            icon_fallback: fallback.map(str::to_string),
        }
    }

    #[test]
    fn resolves_absolute_and_themed_icons_and_prefers_apps_context() {
        let base = temp_dir("resolve");
        let root = base.join("icons");
        let pixmaps = base.join("pixmaps");
        let apps_dir = root.join("hicolor/64x64/apps");
        let status_dir = root.join("hicolor/64x64/status");
        fs::create_dir_all(&apps_dir).unwrap();
        fs::create_dir_all(&status_dir).unwrap();
        fs::create_dir_all(&pixmaps).unwrap();
        fs::write(apps_dir.join("demo.png"), b"png").unwrap();
        fs::write(status_dir.join("demo.png"), b"png").unwrap();
        fs::write(pixmaps.join("demo.svg"), b"svg").unwrap();
        let absolute = base.join("absolute.png");
        fs::write(&absolute, b"png").unwrap();

        let resolver = LinuxIconResolver::new(vec![root], vec![pixmaps]);
        assert_eq!(
            resolver.resolve(&app(absolute.to_str(), None)),
            Some(absolute)
        );
        assert_eq!(
            resolver.resolve(&app(Some("demo"), None)),
            Some(apps_dir.join("demo.png"))
        );
        assert_eq!(
            resolver.resolve(&app(Some("missing"), Some("demo"))),
            Some(apps_dir.join("demo.png"))
        );
        assert_eq!(resolver.resolve(&app(Some("missing"), None)), None);

        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn falls_back_to_pixmaps() {
        let base = temp_dir("pixmap");
        let pixmaps = base.join("pixmaps");
        fs::create_dir_all(&pixmaps).unwrap();
        let icon = pixmaps.join("demo.xpm");
        fs::write(&icon, b"xpm").unwrap();
        fs::set_permissions(&icon, fs::Permissions::from_mode(0o644)).unwrap();

        let resolver = LinuxIconResolver::new(Vec::new(), vec![pixmaps]);
        assert_eq!(resolver.resolve(&app(Some("demo"), None)), Some(icon));

        let _ = fs::remove_dir_all(base);
    }
}
